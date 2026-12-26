use super::support::*;
use super::*;

#[test]
fn legacy_preview_manifest_defaults_and_read_compatibility() {
    // Legacy manifests omit newer optional source/geometry/timing fields.
    let legacy_manifest: shiori_api::PreviewManifest = serde_json::from_value(json!({
        "preview_id": "pv_0123456789abcdef0123456789abcdef",
        "kind": "filmstrip",
        "asset_id": "asset-legacy",
        "version_id": "version-legacy",
        "background": "dark",
        "width": 80,
        "height": 96,
        "processor": {"id": "shiori-frame-preview", "version": "1"},
        "frames": [{
            "index": 0,
            "label": 1,
            "frame_key": "f00",
            "empty": false,
            "source_rect": {"x": 0, "y": 0, "width": 64, "height": 64},
            "preview_rect": {"x": 8, "y": 24, "width": 64, "height": 64},
            "fingerprint": "fp1_legacy",
            "pixel_sha256": "legacy"
        }]
    }))
    .expect("legacy manifest must deserialize");
    assert_eq!(legacy_manifest.sequence, None);
    let frame = &legacy_manifest.frames[0];
    assert_eq!(frame.time_ms, None);
    assert_eq!(frame.source_file, None);
    assert_eq!(frame.source_file_ordinal, 0);
    assert_eq!(frame.rotated, None);
    assert_eq!(frame.trim, None);
    assert_eq!(frame.source_size, None);
    assert_eq!(frame.pivot, None);

    let strip_legacy = |raw: &str| -> String {
        let mut value: Value = serde_json::from_str(raw).expect("manifest json");
        if let Some(object) = value.as_object_mut() {
            object.remove("sequence");
        }
        if let Some(frames) = value.get_mut("frames").and_then(Value::as_array_mut) {
            for frame in frames {
                if let Some(object) = frame.as_object_mut() {
                    for key in [
                        "time_ms",
                        "source_file",
                        "source_file_ordinal",
                        "rotated",
                        "trim",
                        "source_size",
                        "pivot",
                    ] {
                        object.remove(key);
                    }
                }
            }
        }
        serde_json::to_string(&value).expect("encode legacy manifest")
    };

    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let draft_preview = plan.items[0]
        .draft
        .as_ref()
        .unwrap()
        .draft_previews
        .iter()
        .find(|preview| preview.kind == PreviewKind::Filmstrip)
        .expect("draft filmstrip preview");
    let dpv = draft_preview.preview_id.clone();
    let draft_baseline = admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("baseline draft preview read");
    // Stop Core before rewriting the manifest row and removing the cache file
    // so Windows never blocks deletion of a file the worker may hold open.
    proc.stop();
    {
        let db = Connection::open(library.join("catalog.db")).expect("open catalog");
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM draft_previews WHERE preview_id = ?1",
                rusqlite::params![dpv],
                |row| row.get(0),
            )
            .expect("draft manifest row");
        let legacy = strip_legacy(&raw);
        db.execute(
            "UPDATE draft_previews SET manifest_json = ?1 WHERE preview_id = ?2",
            rusqlite::params![legacy, dpv],
        )
        .expect("rewrite draft manifest");
    }
    let draft_cache = library.join("derived/previews").join(format!("{dpv}.png"));
    let _ = fs::remove_file(&draft_cache);
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let draft_rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("legacy draft preview read");
    assert_eq!(draft_rebuilt.image_sha256, draft_baseline.image_sha256);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&draft_rebuilt.data_base64)
            .unwrap(),
        base64::engine::general_purpose::STANDARD
            .decode(&draft_baseline.data_base64)
            .unwrap()
    );
    assert_eq!(draft_rebuilt.preview.sequence, None);
    assert_eq!(
        draft_rebuilt
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>(),
        draft_baseline
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>()
    );
    for frame in &draft_rebuilt.preview.frames {
        assert_eq!(frame.time_ms, None);
        assert_eq!(frame.source_file, None);
        assert_eq!(frame.source_file_ordinal, 0);
        assert_eq!(frame.rotated, None);
        assert_eq!(frame.trim, None);
        assert_eq!(frame.source_size, None);
        assert_eq!(frame.pivot, None);
    }

    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    let asset_id = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().unwrap(),
        other => panic!("unexpected job result: {other:?}"),
    };
    // Contact sheet with a non-default column count is not generated by the
    // background derived preview job, so its manifest index stays untouched.
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(3),
        })
        .expect("contact sheet");
    let committed_baseline = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("baseline committed read");
    proc.stop();
    {
        let db = Connection::open(library.join("catalog.db")).expect("open catalog");
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'preview'",
                rusqlite::params![preview.preview_id],
                |row| row.get(0),
            )
            .expect("committed manifest row");
        let legacy = strip_legacy(&raw);
        db.execute(
            "UPDATE derived_outputs SET manifest_json = ?1
             WHERE cache_key = ?2 AND output_kind = 'preview'",
            rusqlite::params![legacy, preview.preview_id],
        )
        .expect("rewrite committed manifest");
    }
    let committed_cache = library
        .join("derived/previews")
        .join(format!("{}.png", preview.preview_id));
    let _ = fs::remove_file(&committed_cache);
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let committed_rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("legacy committed preview read");
    assert_eq!(
        committed_rebuilt.image_sha256,
        committed_baseline.image_sha256
    );
    assert_eq!(committed_rebuilt.preview.sequence, None);
    assert_eq!(
        committed_rebuilt
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>(),
        committed_baseline
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>()
    );
    for frame in &committed_rebuilt.preview.frames {
        assert_eq!(frame.time_ms, None);
        assert_eq!(frame.source_file, None);
        assert_eq!(frame.source_file_ordinal, 0);
        assert_eq!(frame.rotated, None);
        assert_eq!(frame.trim, None);
        assert_eq!(frame.source_size, None);
        assert_eq!(frame.pivot, None);
    }

    proc.stop();
}
