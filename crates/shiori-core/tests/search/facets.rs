use super::support::*;
use super::*;

#[test]
fn facets_counts_unknowns_aliases_ordering_and_validation() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let _assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "facets-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let result = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("facets");
    let expected_fields = [
        "asset_class",
        "mime",
        "frame_structure_mode",
        "transparent",
        "has_alpha_channel",
        "slot_count",
        "playback_frame_count",
        "fps",
        "loop",
        "tags",
        "series",
        "collection",
    ];
    let names: Vec<&str> = result
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(names, expected_fields);
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = result
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();

    let value_map = |field: &shiori_api::FacetField| -> BTreeMap<String, (u64, Vec<String>)> {
        field
            .values
            .iter()
            .map(|value| (value.value.clone(), (value.count, value.aliases.clone())))
            .collect()
    };

    let class_values = value_map(by_name["asset_class"]);
    assert_eq!(class_values["frame_sequence"].0, 3);
    assert_eq!(class_values["static_image"].0, 1);
    assert_eq!(by_name["asset_class"].values[0].value, "frame_sequence");
    assert_eq!(
        by_name["asset_class"].value_type,
        shiori_api::FacetValueType::Enum
    );
    assert_eq!(by_name["asset_class"].unknown_count, 0);

    assert_eq!(value_map(by_name["mime"])["image/png"].0, 4);

    let mode_values = value_map(by_name["frame_structure_mode"]);
    assert_eq!(mode_values["grid"].0, 3);
    assert_eq!(mode_values["single"].0, 1);

    let transparent_values = value_map(by_name["transparent"]);
    assert_eq!(transparent_values["true"].0, 3);
    assert_eq!(transparent_values["false"].0, 1);
    assert_eq!(
        by_name["transparent"].value_type,
        shiori_api::FacetValueType::Boolean
    );

    let alpha_values = value_map(by_name["has_alpha_channel"]);
    assert_eq!(alpha_values["true"].0, 4);

    let slots = value_map(by_name["slot_count"]);
    assert_eq!(slots["8"].0, 3);
    assert_eq!(slots["1"].0, 1);
    assert_eq!(by_name["slot_count"].values[0].value, "8");

    let playback = value_map(by_name["playback_frame_count"]);
    assert_eq!(playback["7"].0, 2);
    assert_eq!(playback["8"].0, 1);
    assert_eq!(by_name["playback_frame_count"].unknown_count, 1);
    assert_eq!(
        by_name["playback_frame_count"].value_type,
        shiori_api::FacetValueType::Integer
    );

    let fps = value_map(by_name["fps"]);
    assert_eq!(fps["12"].0, 3);
    assert_eq!(by_name["fps"].unknown_count, 1);
    assert_eq!(
        by_name["fps"].value_type,
        shiori_api::FacetValueType::Number
    );

    let loop_values = value_map(by_name["loop"]);
    assert_eq!(loop_values["false"].0, 2);
    assert_eq!(loop_values["true"].0, 1);
    assert_eq!(by_name["loop"].unknown_count, 1);
    assert_eq!(
        by_name["loop"].values[0].value, "false",
        "values sorted by count desc then value asc"
    );

    let tags = value_map(by_name["tags"]);
    assert_eq!(tags["向上爆发"].0, 4);
    assert_eq!(tags["灰白"].0, 4);
    assert_eq!(tags["爆发"].0, 4);
    assert_eq!(
        tags["向上爆发"].1,
        vec![
            "upward_burst".to_string(),
            "upward burst".to_string(),
            "upward-burst".to_string()
        ]
    );
    assert!(tags["灰白"].1.iter().any(|alias| alias == "gray"));
    assert!(tags["灰白"].1.iter().any(|alias| alias == "grey"));
    assert_eq!(
        tags["爆发"].1,
        vec!["burst".to_string(), "explosion".to_string()]
    );
    assert_eq!(by_name["tags"].unknown_count, 0);
    assert_eq!(
        by_name["tags"].value_type,
        shiori_api::FacetValueType::String
    );

    // Sorted by count desc then value asc for every field.
    for field in &result.fields {
        for pair in field.values.windows(2) {
            assert!(
                pair[0].count > pair[1].count
                    || (pair[0].count == pair[1].count && pair[0].value <= pair[1].value),
                "unsorted values in {}: {:?}",
                field.name,
                field.values
            );
        }
    }

    // Filters are applied before counting.
    let filtered = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                transparent: Some(true),
                ..SearchFilters::default()
            }),
            fields: Some(vec![
                "playback_frame_count".to_string(),
                "loop".to_string(),
                "tags".to_string(),
            ]),
        })
        .expect("filtered facets");
    assert_eq!(filtered.fields.len(), 3);
    assert_eq!(filtered.fields[0].name, "playback_frame_count");
    assert_eq!(filtered.fields[0].unknown_count, 0);
    let filtered_playback = value_map(&filtered.fields[0]);
    assert_eq!(filtered_playback["7"].0, 2);
    assert_eq!(filtered_playback["8"].0, 1);
    let filtered_loop = value_map(&filtered.fields[1]);
    assert_eq!(filtered_loop["false"].0, 2);
    assert_eq!(filtered_loop["true"].0, 1);
    assert_eq!(value_map(&filtered.fields[2])["向上爆发"].0, 3);

    // Static candidate has unknown sequence facts.
    let static_facets = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                transparent: Some(false),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["playback_frame_count".to_string(), "tags".to_string()]),
        })
        .expect("static facets");
    assert_eq!(static_facets.fields[0].values.len(), 0);
    assert_eq!(static_facets.fields[0].unknown_count, 1);
    assert_eq!(value_map(&static_facets.fields[1])["向上爆发"].0, 1);

    // Facet candidate counts agree with search candidate counts.
    let search_count = search(
        &mut data,
        None,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("search");
    assert_eq!(search_count.items.len(), 3);

    let error = expect_api_error(data.call_value(
        "facets.list",
        json!({ "fields": ["color_space"] }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "unknown facet field");
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("color_space")
    );
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );

    let error = expect_api_error(data.call_value(
        "facets.list",
        json!({ "filters": { "transparency": true } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("transparency")
    );

    proc.stop();
}

#[test]
fn facets_sequence_fields_follow_matched_sequence() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let item = ImportManifestItem {
        source: SampleCode::A.relative_path().to_string(),
        metadata: Some(samples::sample_metadata(SampleCode::A)),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(samples::grid_spec()),
            empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
            frames: None,
            sequences: Some(vec![
                SequenceSpec {
                    name: "default".to_string(),
                    frames: samples::atlas_sequence_frames(false),
                    fps: Some(samples::ATLAS_FPS),
                    frame_durations_ms: None,
                    loop_play: false,
                    pivot: None,
                },
                SequenceSpec {
                    name: "short".to_string(),
                    frames: vec!["f04".to_string(), "f05".to_string()],
                    fps: Some(24.0),
                    frame_durations_ms: None,
                    loop_play: true,
                    pivot: None,
                },
            ]),
        }),
        files: None,
        placement: None,
    };
    let (_, assets) = import_manifest(&mut admin, &root_id, ImportManifest { items: vec![item] });
    wait_index_ready(&workspace.library, 1);
    let session = issue_session(&mut admin, "facets-seq-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let filters = SearchFilters {
        playback_frame_count: Some(2),
        fps: Some(24.0),
        loop_play: Some(true),
        ..SearchFilters::default()
    };
    let matched =
        search(&mut data, None, filters.clone(), Some(50), None, None).expect("sequence search");
    assert_eq!(matched.items.len(), 1);
    let card = &matched.items[0];
    assert_eq!(card.asset_id, assets[0].asset_id);
    assert_eq!(card.matched_sequence.as_deref(), Some("short"));
    assert_eq!(card.facts.playback_frame_count, Some(2));
    assert_eq!(card.facts.fps, Some(24.0));
    assert_eq!(card.facts.loop_play, Some(true));

    let sequence_fields = vec![
        "playback_frame_count".to_string(),
        "fps".to_string(),
        "loop".to_string(),
    ];
    let facets = data
        .facets_list(&FacetsListParams {
            filters: Some(filters),
            fields: Some(sequence_fields.clone()),
        })
        .expect("sequence facets");
    assert_eq!(facets.fields.len(), 3);
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    for (name, expected_value) in [
        ("playback_frame_count", "2"),
        ("fps", "24"),
        ("loop", "true"),
    ] {
        let field = by_name[name];
        assert_eq!(field.values.len(), 1, "field {name}");
        assert_eq!(field.values[0].value, expected_value, "field {name}");
        assert_eq!(field.values[0].count, 1, "field {name}");
        assert_eq!(field.unknown_count, 0, "field {name}");
    }

    // Without sequence filters, facets fall back to the default sequence summary.
    let default_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(sequence_fields.clone()),
        })
        .expect("default facets");
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = default_facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    for (name, expected_value) in [
        ("playback_frame_count", "7"),
        ("fps", "12"),
        ("loop", "false"),
    ] {
        let field = by_name[name];
        assert_eq!(field.values.len(), 1, "field {name}");
        assert_eq!(field.values[0].value, expected_value, "field {name}");
        assert_eq!(field.values[0].count, 1, "field {name}");
        assert_eq!(field.unknown_count, 0, "field {name}");
    }

    // A non-sequence filter also falls back to the default sequence summary.
    let class_facets = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            }),
            fields: Some(sequence_fields),
        })
        .expect("class facets");
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = class_facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    assert_eq!(by_name["playback_frame_count"].values[0].value, "7");
    assert_eq!(by_name["fps"].values[0].value, "12");
    assert_eq!(by_name["loop"].values[0].value, "false");

    proc.stop();
}
