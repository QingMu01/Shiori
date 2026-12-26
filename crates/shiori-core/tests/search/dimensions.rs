use super::support::*;
use super::*;

#[test]
fn opaque_sample_d_alpha_and_transparent_filters() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let d_id = assets.get(&SampleCode::D).unwrap().asset_id.clone();

    let d_only = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(false),
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("opaque alpha search");
    assert_eq!(search_ids(&d_only), vec![d_id.clone()]);
    let card = &d_only.items[0];
    assert!(card.facts.has_alpha_channel);
    assert_eq!(card.facts.transparent_pixel_count, 0);
    assert!(card.facts.is_fully_opaque);
    assert_eq!(card.facts.source_width, 64);
    assert_eq!(card.facts.source_height, 64);
    assert_eq!(card.facts.cell_width, Some(64));
    assert_eq!(card.facts.cell_height, Some(64));
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.field == "transparent" && reason.detail.contains("no transparent"))
    );

    let transparent_false = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("transparent=false search");
    assert_eq!(search_ids(&transparent_false), vec![d_id.clone()]);

    let transparent_true = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("transparent=true search");
    let transparent_ids: Vec<String> = search_ids(&transparent_true);
    assert!(!transparent_ids.contains(&d_id));
    let mut expected_transparent: Vec<String> = [SampleCode::A, SampleCode::B, SampleCode::C]
        .iter()
        .map(|code| assets.get(code).unwrap().asset_id.clone())
        .collect();
    expected_transparent.sort();
    assert_eq!(transparent_ids, expected_transparent);

    let alpha_true = search(
        &mut admin,
        None,
        SearchFilters {
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("alpha search");
    assert_eq!(alpha_true.items.len(), 4);
    assert!(alpha_true.items.iter().any(|card| card.asset_id == d_id));

    proc.stop();
}

#[test]
fn swapped_source_and_cell_dimensions_with_unknown_cell_exclusion() {
    let workspace = make_workspace();
    write_png_for_search(&workspace.samples_root, "swap/wide.png", 128, 64);
    write_png_for_search(&workspace.samples_root, "swap/tall.png", 64, 128);
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let grid_item = |source: &str, cell: [u32; 2], title: &str| ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(GridSpec {
                columns: 2,
                rows: 2,
                origin: [0, 0],
                cell,
                gap: [0, 0],
                order: FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec![
                    "f00".to_string(),
                    "f01".to_string(),
                    "f02".to_string(),
                    "f03".to_string(),
                ],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let mixed_item = ImportManifestItem {
        source: "swap/wide.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("mixed".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Explicit,
            grid: None,
            empty_keys: None,
            frames: Some(vec![
                FrameSpec {
                    key: "e0".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "e1".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 8,
                        y: 0,
                        width: 8,
                        height: 8,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
            ]),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["e0".to_string(), "e1".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let manifest = ImportManifest {
        items: vec![
            grid_item("swap/wide.png", [64, 32], "wide"),
            grid_item("swap/tall.png", [32, 64], "tall"),
            mixed_item,
        ],
    };
    let (_job, imported) = import_manifest(&mut admin, &root_id, manifest);
    assert_eq!(imported.len(), 3);
    let wide = imported[0].asset_id.clone();
    let tall = imported[1].asset_id.clone();
    let mixed = imported[2].asset_id.clone();
    wait_index_ready(&workspace.library, 3);

    let ids = |client: &mut ApiClient, filters: SearchFilters| -> Vec<String> {
        let result = search(client, None, filters, Some(50), None, None).expect("swap search");
        let mut ids = search_ids(&result);
        ids.sort();
        ids
    };
    let sorted = |mut values: Vec<String>| {
        values.sort();
        values
    };

    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(128),
                height: Some(64),
                ..SearchFilters::default()
            }
        ),
        sorted(vec![wide.clone(), mixed.clone()])
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(128),
                height: Some(128),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 64,
                    height: 32,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![wide.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 32,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    // Swapped combinations must not match each other.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                cell_size: Some(Size {
                    width: 64,
                    height: 32,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                cell_size: Some(Size {
                    width: 32,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    // Different cell size and heterogeneous/unknown cell size are excluded.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 64,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 128,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );

    let all = search(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("all");
    let wide_card = all.items.iter().find(|card| card.asset_id == wide).unwrap();
    assert_eq!(wide_card.facts.source_width, 128);
    assert_eq!(wide_card.facts.source_height, 64);
    assert_eq!(wide_card.facts.cell_width, Some(64));
    assert_eq!(wide_card.facts.cell_height, Some(32));
    let tall_card = all.items.iter().find(|card| card.asset_id == tall).unwrap();
    assert_eq!(tall_card.facts.source_width, 64);
    assert_eq!(tall_card.facts.source_height, 128);
    assert_eq!(tall_card.facts.cell_width, Some(32));
    assert_eq!(tall_card.facts.cell_height, Some(64));
    let mixed_card = all
        .items
        .iter()
        .find(|card| card.asset_id == mixed)
        .unwrap();
    assert_eq!(mixed_card.facts.source_width, 128);
    assert_eq!(mixed_card.facts.source_height, 64);
    assert_eq!(mixed_card.facts.cell_width, None);
    assert_eq!(mixed_card.facts.cell_height, None);

    proc.stop();
}
