use super::support::*;
use super::*;

#[test]
fn frame_structure_normalizes_grids_keys_warnings_and_errors() {
    let spec_a = samples::sample_frame_structure(SampleCode::A);
    let normalized = frames::normalize_frame_structure(&spec_a, 256, 128).expect("normalize A");
    assert_eq!(normalized.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(normalized.frame_map.frames.len(), 8);
    let keys: Vec<&str> = normalized
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"]
    );
    let f04 = normalized
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f04")
        .unwrap();
    assert_eq!(
        (f04.rect.x, f04.rect.y, f04.rect.width, f04.rect.height),
        (0, 64, 64, 64)
    );
    let f07 = normalized
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f07")
        .unwrap();
    assert_eq!((f07.rect.x, f07.rect.y), (192, 64));
    assert!(f07.empty);
    assert_eq!(normalized.default_sequence.as_deref(), Some("default"));
    assert_eq!(normalized.summary.slot_count, 8);
    assert_eq!(normalized.summary.empty_slot_count, 1);
    assert_eq!(normalized.summary.cell_width, Some(64));
    assert_eq!(normalized.summary.cell_height, Some(64));
    assert_eq!(normalized.summary.playback_frame_count, Some(7));
    assert_eq!(normalized.summary.fps, Some(12.0));
    assert_eq!(normalized.summary.loop_play, Some(false));
    assert_eq!(normalized.warnings.len(), 1);
    assert_eq!(normalized.warnings[0].code, "empty_slot_not_in_sequence");
    assert_eq!(normalized.warnings[0].details["frame_key"], json!("f07"));

    // B plays the empty slot and produces the corresponding warning instead.
    let spec_b = samples::sample_frame_structure(SampleCode::B);
    let normalized_b = frames::normalize_frame_structure(&spec_b, 256, 128).expect("normalize B");
    assert_eq!(normalized_b.summary.playback_frame_count, Some(8));
    assert!(
        normalized_b
            .warnings
            .iter()
            .any(|warning| warning.code == "sequence_includes_empty_frame")
    );
    assert!(
        !normalized_b
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );

    // Single mode defaults and forbidden extra fields.
    let single = frames::normalize_frame_structure(&single_spec(), 64, 64).expect("single");
    assert_eq!(single.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(single.frame_map.frames.len(), 1);
    assert_eq!(single.frame_map.frames[0].key, "f00");
    assert_eq!(single.summary.slot_count, 1);
    assert_eq!(single.summary.cell_width, Some(64));
    assert_eq!(single.summary.playback_frame_count, None);
    let single_with_grid = FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: Some(samples::grid_spec()),
        empty_keys: None,
        sequences: None,
        frames: None,
    };
    let err = frames::normalize_frame_structure(&single_with_grid, 64, 64).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);

    // Out-of-bounds message details identify the first offending slot.
    let width_err = frames::normalize_frame_structure(&spec_a, 256, 120).unwrap_err();
    assert_eq!(width_err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        width_err.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        width_err.details.get("slot_index").and_then(Value::as_u64),
        Some(4)
    );
    assert_eq!(
        width_err.details.get("frame_key").and_then(Value::as_str),
        Some("f04")
    );
    assert_eq!(
        width_err.details.get("rect"),
        Some(&json!({"x": 0, "y": 64, "width": 64, "height": 64}))
    );
    assert_eq!(
        width_err
            .details
            .get("source_width")
            .and_then(Value::as_u64),
        Some(256)
    );
    assert_eq!(
        width_err
            .details
            .get("source_height")
            .and_then(Value::as_u64),
        Some(120)
    );

    // Column-major ordering changes coordinates and the first offending slot.
    let mut column_spec = spec_a.clone();
    let mut grid = samples::grid_spec();
    grid.order = shiori_api::FrameOrder::ColumnMajor;
    column_spec.grid = Some(grid);
    let col = frames::normalize_frame_structure(&column_spec, 256, 128).expect("column major");
    let f01 = col
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f01")
        .unwrap();
    assert_eq!((f01.rect.x, f01.rect.y), (0, 64));

    // Margin warning reports both unused margins.
    let margin_spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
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
    };
    let margin = frames::normalize_frame_structure(&margin_spec, 100, 50).expect("margin");
    let warning = margin
        .warnings
        .iter()
        .find(|warning| warning.code == "grid_margin_unused")
        .expect("margin warning");
    assert_eq!(warning.details["right_margin"], json!(40));
    assert_eq!(warning.details["bottom_margin"], json!(20));

    // 101 slots switch to three-digit keys.
    let big_spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(shiori_api::GridSpec {
            columns: 101,
            rows: 1,
            origin: [0, 0],
            cell: [1, 1],
            gap: [0, 0],
            order: shiori_api::FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![shiori_api::SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f000".to_string(), "f100".to_string()],
            fps: Some(1.0),
            frame_durations_ms: None,
            loop_play: false,
            pivot: None,
        }]),
    };
    let big = frames::normalize_frame_structure(&big_spec, 101, 1).expect("101 slots");
    assert_eq!(big.frame_map.frames.first().unwrap().key, "f000");
    assert_eq!(big.frame_map.frames.last().unwrap().key, "f100");
    assert_eq!(big.summary.slot_count, 101);

    // Validation errors.
    let mut dup_empty = spec_a.clone();
    dup_empty.empty_keys = Some(vec!["f07".to_string(), "f07".to_string()]);
    let err = frames::normalize_frame_structure(&dup_empty, 256, 128).unwrap_err();
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("duplicate_empty_key")
    );
    let mut unknown_empty = spec_a.clone();
    unknown_empty.empty_keys = Some(vec!["f99".to_string()]);
    let err = frames::normalize_frame_structure(&unknown_empty, 256, 128).unwrap_err();
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("unknown_frame_key")
    );
    let mut bad_fps = spec_a.clone();
    bad_fps.sequences.as_mut().unwrap()[0].fps = Some(1000.5);
    let err = frames::normalize_frame_structure(&bad_fps, 256, 128).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    let mut durations = spec_a.clone();
    durations.sequences.as_mut().unwrap()[0].frame_durations_ms = Some(vec![100]);
    let err = frames::normalize_frame_structure(&durations, 256, 128).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("timing_conflict")
    );
    for mode in [FrameStructureMode::Explicit, FrameStructureMode::Files] {
        let spec = FrameStructureSpec {
            mode,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        };
        let err = frames::normalize_frame_structure(&spec, 64, 64).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
        assert_eq!(
            err.details.get("reason").and_then(Value::as_str),
            Some("missing_field")
        );
    }
}

// ---------------------------------------------------------------------------
// Content read
// ---------------------------------------------------------------------------

#[test]
fn content_read_supports_chunks_versions_roles_trash_and_bounds() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let d_bytes = fs::read(samples_root.join("d/upward_burst.png")).expect("read D");
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = start_core(&library, &runtime, &log);

    let params = ContentReadParams {
        ordinal: None,
        asset_id: seeded.asset_id.clone(),
        version_id: None,
        file_role: None,
        offset: None,
        max_bytes: None,
    };
    let seeded_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(seeded_view.version.technical_facts.source_width, 64);
    assert_eq!(seeded_view.version.technical_facts.source_height, 64);
    assert!(seeded_view.version.technical_facts.has_alpha_channel);
    assert_eq!(
        seeded_view.version.technical_facts.transparent_pixel_count,
        0
    );
    assert!(seeded_view.version.technical_facts.is_fully_opaque);
    let full = admin.content_read(&params).expect("full read");
    assert_eq!(full.asset_id, seeded.asset_id);
    assert_eq!(full.version_id, seeded.version_id);
    assert_eq!(full.file_role, shiori_api::FileRole::Primary);
    assert_eq!(full.name, "upward_burst.png");
    assert_eq!(full.mime, "image/png");
    assert_eq!(full.sha256, seeded.blob_sha256);
    assert_eq!(full.total_size, d_bytes.len() as u64);
    assert_eq!(full.offset, 0);
    assert_eq!(full.bytes_returned, d_bytes.len() as u64);
    assert!(!full.truncated);
    assert_eq!(full.encoding, "base64");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&full.data_base64)
        .expect("decode base64");
    assert_eq!(decoded, d_bytes);

    let head = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            max_bytes: Some(100),
            ..params.clone()
        })
        .expect("head chunk");
    assert_eq!(head.bytes_returned, 100);
    assert!(head.truncated);
    let head_bytes = base64::engine::general_purpose::STANDARD
        .decode(&head.data_base64)
        .unwrap();
    assert_eq!(&head_bytes[..], &d_bytes[..100]);

    let rest = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            offset: Some(100),
            max_bytes: Some(1024 * 1024),
            ..params.clone()
        })
        .expect("rest chunk");
    assert_eq!(rest.bytes_returned, (d_bytes.len() - 100) as u64);
    assert!(!rest.truncated);
    let rest_bytes = base64::engine::general_purpose::STANDARD
        .decode(&rest.data_base64)
        .unwrap();
    assert_eq!(&rest_bytes[..], &d_bytes[100..]);

    let at_end = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            offset: Some(d_bytes.len() as u64),
            ..params.clone()
        })
        .expect("offset at end");
    assert_eq!(at_end.bytes_returned, 0);
    assert!(!at_end.truncated);
    assert_eq!(at_end.data_base64, "");

    let past_end = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        offset: Some(d_bytes.len() as u64 + 1),
        ..params.clone()
    }));
    assert_eq!(past_end.code, ErrorCode::InvalidRequest);
    assert_eq!(
        past_end.details.get("field").and_then(Value::as_str),
        Some("offset")
    );

    let zero_max = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        max_bytes: Some(0),
        ..params.clone()
    }));
    assert_eq!(zero_max.code, ErrorCode::InvalidRequest);
    assert_eq!(
        zero_max.details.get("max").and_then(Value::as_u64),
        Some(shiori_api::MAX_CONTENT_READ_BYTES)
    );
    let over_max = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        max_bytes: Some(shiori_api::MAX_CONTENT_READ_BYTES + 1),
        ..params.clone()
    }));
    assert_eq!(over_max.code, ErrorCode::InvalidRequest);

    let missing_role = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        file_role: Some(shiori_api::FileRole::Attachment),
        ..params.clone()
    }));
    assert_eq!(missing_role.code, ErrorCode::NotFound);

    // Unknown asset/version.
    let unknown_asset = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: uuid::Uuid::new_v4().to_string(),
        ..params.clone()
    }));
    assert_eq!(unknown_asset.code, ErrorCode::NotFound);
    let unknown_version = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        version_id: Some(uuid::Uuid::new_v4().to_string()),
        ..params.clone()
    }));
    assert_eq!(unknown_version.code, ErrorCode::NotFound);

    // Version replacement keeps the old version readable by explicit ID.
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace D with A");
    let new_version = replaced.new_version_id.expect("new version");
    assert_eq!(replaced.current_version_id, new_version);
    let old_read = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            version_id: Some(seeded.version_id.clone()),
            ..params.clone()
        })
        .expect("old version read");
    assert_eq!(old_read.sha256, seeded.blob_sha256);
    let new_read = admin.content_read(&params).expect("new current read");
    assert_eq!(new_read.version_id, new_version);
    assert_eq!(
        new_read.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );

    // Trashed assets stay readable by explicit request.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed_read = admin.content_read(&params).expect("trashed read");
    assert_eq!(trashed_read.bytes_returned, new_read.total_size);

    // Purge makes content unreadable.
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = ?1",
            [&seeded.asset_id],
        )
        .unwrap();
    }
    let purged = expect_api_error(admin.content_read(&params));
    assert_eq!(purged.code, ErrorCode::NotFound);
    assert!(purged.details.is_empty());

    stop_core(proc);
}

// ---------------------------------------------------------------------------
// Metadata
// ---------------------------------------------------------------------------
