use super::support::*;
use super::*;

fn check_hard_filter_matrix(data: &mut ApiClient, assets: &HashMap<SampleCode, ImportedAsset>) {
    let ids = |codes: &[SampleCode], map: &HashMap<SampleCode, ImportedAsset>| -> Vec<String> {
        let mut output: Vec<String> = codes
            .iter()
            .map(|code| map.get(code).unwrap().asset_id.clone())
            .collect();
        output.sort();
        output
    };

    let check = |client: &mut ApiClient, filters: SearchFilters, expected: Vec<String>| {
        let result = search(client, None, filters, Some(50), None, None).expect("filter search");
        let mut actual = search_ids(&result);
        actual.sort();
        assert_eq!(actual, expected);
    };

    check(
        data,
        SearchFilters {
            asset_class: Some(AssetClass::StaticImage),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], assets),
    );
    check(
        data,
        SearchFilters {
            asset_class: Some(AssetClass::FrameSequence),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            mime: Some("image/png".to_string()),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            mime: Some("image/jpeg".to_string()),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            width: Some(256),
            height: Some(128),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            width: Some(64),
            height: Some(64),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], assets),
    );
    // Single mode cell size equals source size and is known.
    check(
        data,
        SearchFilters {
            cell_size: Some(Size {
                width: 64,
                height: 64,
            }),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            cell_size: Some(Size {
                width: 32,
                height: 32,
            }),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    // D has an alpha channel but zero transparent pixels.
    check(
        data,
        SearchFilters {
            transparent: Some(false),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], assets),
    );
    check(
        data,
        SearchFilters {
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            has_alpha_channel: Some(false),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Grid),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Single),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], assets),
    );
    check(
        data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Explicit),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            slot_count: Some(8),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            slot_count: Some(1),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], assets),
    );
    check(
        data,
        SearchFilters {
            playback_frame_count: Some(7),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            playback_frame_count: Some(8),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::B], assets),
    );
    // D has no sequence facts: explicit sequence filters exclude it.
    check(
        data,
        SearchFilters {
            fps: Some(12.0),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            fps: Some(24.0),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B], assets),
    );
    check(
        data,
        SearchFilters {
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::C], assets),
    );
    check(
        data,
        SearchFilters {
            playback_frame_count: Some(1),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        data,
        SearchFilters {
            tags: Some(vec![" 向上爆发 ".to_string(), "灰白".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            tags: Some(vec!["gray".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            missing_fields: Some(vec!["category".to_string(), "notes".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            assets,
        ),
    );
    check(
        data,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string()]),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
}

#[test]
fn hard_filters_matrix_unknown_facts_and_missing_fields() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let root_id = admin
        .admin_import_root_list()
        .expect("roots")
        .roots
        .first()
        .expect("root")
        .root_id
        .clone();
    let session = issue_session(&mut admin, "matrix-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    check_hard_filter_matrix(&mut data, &assets);

    // Additional assets: multi-sequence and missing metadata.
    let multi = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        metadata: Some(MetadataFields {
            title: Some("多序列测试".to_string()),
            tags: vec!["多序列".to_string()],
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(GridSpec {
                columns: 4,
                rows: 2,
                origin: [0, 0],
                cell: [64, 64],
                gap: [0, 0],
                order: FrameOrder::RowMajor,
            }),
            empty_keys: Some(vec!["f07".to_string()]),
            frames: None,
            sequences: Some(vec![
                SequenceSpec {
                    name: "loop7".to_string(),
                    frames: samples::atlas_sequence_frames(false),
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: true,
                    pivot: None,
                },
                SequenceSpec {
                    name: "once8".to_string(),
                    frames: samples::atlas_sequence_frames(true),
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: false,
                    pivot: None,
                },
            ]),
        }),
        files: None,
        placement: None,
    };
    let missing = ImportManifestItem {
        source: "d/upward_burst.png".to_string(),
        metadata: Some(MetadataFields {
            summary: Some("has summary".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        }),
        files: None,
        placement: None,
    };
    let (_, extra_assets) = import_manifest(
        &mut admin,
        &root_id,
        ImportManifest {
            items: vec![multi, missing],
        },
    );
    wait_index_ready(&workspace.library, 6);
    let multi_id = extra_assets[0].asset_id.clone();
    let missing_id = extra_assets[1].asset_id.clone();

    // Same Sequence must satisfy all sequence filters.
    let none = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("same sequence none");
    assert!(none.items.iter().all(|card| card.asset_id != multi_id));
    assert!(
        none.items
            .iter()
            .all(|card| card.asset_id != assets[&SampleCode::D].asset_id)
    );

    let matched = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("multi sequence match");
    let card = matched
        .items
        .iter()
        .find(|card| card.asset_id == multi_id)
        .expect("multi asset matched");
    assert_eq!(card.matched_sequence.as_deref(), Some("loop7"));
    assert_eq!(card.facts.playback_frame_count, Some(7));
    assert_eq!(card.facts.loop_play, Some(true));

    let matched_once = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(8),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("multi once match");
    let card = matched_once
        .items
        .iter()
        .find(|card| card.asset_id == multi_id)
        .expect("multi asset matched once8");
    assert_eq!(card.matched_sequence.as_deref(), Some("once8"));
    assert_eq!(card.facts.playback_frame_count, Some(8));

    // missing_fields: all listed fields must be missing; unknown field name rejected.
    let missing_result = search(
        &mut data,
        None,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string(), "tags".to_string()]),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("missing fields");
    assert_eq!(search_ids(&missing_result), vec![missing_id.clone()]);
    let none_missing = search(
        &mut data,
        None,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string(), "summary".to_string()]),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("missing title+summary");
    assert!(
        none_missing
            .items
            .iter()
            .all(|card| card.asset_id != missing_id)
    );

    let error = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "missing_fields": ["sha256"] } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("missing_fields")
    );

    // Unfiltered search returns every active asset.
    let everything = search(
        &mut data,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("all");
    assert_eq!(everything.items.len(), 6);

    proc.stop();
}
