use super::support::*;
use super::*;

#[test]
fn import_plan_frame_structure_and_metadata_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let plan_items = |admin: &mut ApiClient, items: Vec<shiori_api::ImportManifestItem>| {
        admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest { items },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    };

    // Out-of-bounds on a 64x64 source: f01 is the first offending slot.
    let mut item = samples::sample_manifest_item(SampleCode::A);
    item.source = "d/upward_burst.png".to_string();
    let result = plan_items(&mut admin, vec![item]);
    let error = result.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        error.details.get("slot_index").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        error.details.get("frame_key").and_then(Value::as_str),
        Some("f01")
    );
    assert_eq!(error.details.get("column").and_then(Value::as_u64), Some(1));
    assert_eq!(error.details.get("row").and_then(Value::as_u64), Some(0));
    assert_eq!(
        error.details.get("source_width").and_then(Value::as_u64),
        Some(64)
    );
    assert_eq!(
        error.details.get("source_height").and_then(Value::as_u64),
        Some(64)
    );

    // Margin warning includes both margins (including zero-valued sides).
    let margin_item = shiori_api::ImportManifestItem {
        source: "d/upward_burst.png".to_string(),
        metadata: None,
        frame_structure: Some(shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Grid,
            grid: Some(shiori_api::GridSpec {
                columns: 2,
                rows: 1,
                origin: [0, 0],
                cell: [30, 30],
                gap: [0, 0],
                order: shiori_api::FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![shiori_api::SequenceSpec {
                name: "default".to_string(),
                frames: vec!["f00".to_string()],
                fps: Some(10.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        files: None,
        placement: None,
    };
    let result = plan_items(&mut admin, vec![margin_item]);
    assert!(result.items[0].ok, "{:?}", result.items[0].error);
    let warning = result.items[0]
        .warnings
        .iter()
        .find(|warning| warning.code == "grid_margin_unused")
        .expect("margin warning");
    assert_eq!(warning.details.get("right_margin"), Some(&json!(4)));
    assert_eq!(warning.details.get("bottom_margin"), Some(&json!(34)));

    // Column-major swaps row/column geometry.
    let mut column_item = samples::sample_manifest_item(SampleCode::A);
    if let Some(spec) = column_item.frame_structure.as_mut()
        && let Some(grid) = spec.grid.as_mut()
    {
        grid.order = shiori_api::FrameOrder::ColumnMajor;
    }
    let result = plan_items(&mut admin, vec![column_item]);
    assert!(result.items[0].ok, "{:?}", result.items[0].error);
    let draft = result.items[0].draft.as_ref().unwrap();
    let f01 = draft
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f01")
        .unwrap();
    assert_eq!(
        f01.rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );

    // Empty frame warnings.
    let result = plan_items(
        &mut admin,
        vec![samples::sample_manifest_item(SampleCode::A)],
    );
    assert!(
        result.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );
    let result = plan_items(
        &mut admin,
        vec![samples::sample_manifest_item(SampleCode::B)],
    );
    assert!(
        result.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "sequence_includes_empty_frame")
    );

    // Invalid empty keys, sequences and single extra fields.
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure.as_mut().unwrap().empty_keys = Some(vec!["f99".to_string()]);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("unknown_frame_key")
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure.as_mut().unwrap().empty_keys =
        Some(vec!["f07".to_string(), "f07".to_string()]);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("duplicate_empty_key")
    );
    for mut spec in [
        samples::sample_frame_structure(SampleCode::A),
        samples::sample_frame_structure(SampleCode::A),
    ]
    .into_iter()
    {
        spec.sequences.as_mut().unwrap()[0].frames = vec!["f99".to_string()];
        let mut bad = samples::sample_manifest_item(SampleCode::A);
        bad.frame_structure = Some(spec);
        let result = plan_items(&mut admin, vec![bad]);
        assert_eq!(
            result.items[0].error.as_ref().unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .fps = None;
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .fps = Some(0.0);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .name = " ".to_string();
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    let mut seq = bad
        .frame_structure
        .as_ref()
        .unwrap()
        .sequences
        .as_ref()
        .unwrap()[0]
        .clone();
    seq.name = "default".to_string();
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()
        .push(seq);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .frame_durations_ms = Some(vec![100]);
    let result = plan_items(&mut admin, vec![bad]);
    let error = result.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("timing_conflict")
    );
    let single_cases = [
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: Some(samples::grid_spec()),
            empty_keys: None,
            sequences: None,
            frames: None,
        },
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: None,
            empty_keys: Some(vec!["f00".to_string()]),
            sequences: None,
            frames: None,
        },
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            sequences: samples::sample_frame_structure(SampleCode::A).sequences,
            frames: None,
        },
    ];
    for spec in single_cases {
        let mut bad = samples::sample_manifest_item(SampleCode::D);
        bad.frame_structure = Some(spec);
        let result = plan_items(&mut admin, vec![bad]);
        assert_eq!(
            result.items[0].error.as_ref().unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    for mode in [
        shiori_api::FrameStructureMode::Explicit,
        shiori_api::FrameStructureMode::Files,
    ] {
        let mut bad = samples::sample_manifest_item(SampleCode::D);
        bad.frame_structure = Some(shiori_api::FrameStructureSpec {
            mode,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        });
        let result = plan_items(&mut admin, vec![bad]);
        let error = result.items[0].error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("missing_field")
        );
    }

    // Missing loop is rejected as invalid_request (schema-level manifest structure).
    let bad_loop = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({
            "root_id": root_id,
            "manifest": {"items": [{
                "source": "a/upward_burst.png",
                "frame_structure": {
                    "mode": "grid",
                    "grid": {"columns": 4, "rows": 2, "origin": [0,0], "cell": [64,64], "gap": [0,0], "order": "row_major"},
                    "sequences": [{"name": "default", "frames": ["f00"], "fps": 12.0}]
                }
            }]}
        }),
        None,
    ));
    assert_eq!(bad_loop.code, ErrorCode::InvalidRequest);

    // Metadata validation is per-item and distinguishes unknown/type/length.
    let mut bad_meta = samples::sample_manifest_item(SampleCode::D);
    bad_meta.metadata = Some(shiori_api::MetadataFields::default());
    let raw_unknown = json!({
        "root_id": root_id,
        "manifest": {"items": [{
            "source": "d/upward_burst.png",
            "metadata": {"title": "ok", "sha256": "not-writable"}
        }]}
    });
    let result: ImportPlanResultValue = serde_json::from_value(
        admin
            .call_value("assets.import.plan", raw_unknown, None)
            .expect("plan unknown metadata"),
    )
    .unwrap();
    let item = &result.items[0];
    assert!(!item.ok);
    assert_eq!(item.error.as_ref().unwrap().code, ErrorCode::InvalidRequest);
    assert_eq!(
        item.error
            .as_ref()
            .unwrap()
            .details
            .get("field")
            .and_then(Value::as_str),
        Some("sha256")
    );
    let raw_type = json!({
        "root_id": root_id,
        "manifest": {"items": [{
            "source": "d/upward_burst.png",
            "metadata": {"title": 42}
        }]}
    });
    let value = admin
        .call_value("assets.import.plan", raw_type, None)
        .expect("plan bad metadata type");
    let result: ImportPlanResultValue = serde_json::from_value(value).unwrap();
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("invalid_type")
    );
    let _ = bad_meta;

    proc.stop();
}
