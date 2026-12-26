use super::support::*;
use super::*;

#[test]
fn frame_level_search_excludes_confirmed_empty_slots() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_search_coverage(&mut admin, 4);
    let result = admin
        .assets_search(&SearchParams {
            query: Some("fade frame 向上爆发".to_string()),
            result_level: Some(shiori_api::SearchResultLevel::Frame),
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("frame-level search");
    let b = &assets[&SampleCode::B];
    assert!(
        result
            .items
            .iter()
            .all(|card| card.frame_key.as_deref() != Some("f07")),
        "confirmed empty slot f07 must not be returned as a search frame: {:?}",
        result
            .items
            .iter()
            .map(|card| card.frame_key.clone())
            .collect::<Vec<_>>()
    );
    let b_cards: Vec<&shiori_api::SearchCard> = result
        .items
        .iter()
        .filter(|card| card.asset_id == b.asset_id)
        .collect();
    assert!(!b_cards.is_empty());
    assert!(
        b_cards
            .iter()
            .any(|card| card.frame_key.as_deref() == Some("f06"))
    );
    proc.stop();
}

#[test]
fn explicit_and_files_modes_match_positive_hard_filters() {
    let workspace = make_workspace();
    write_png_for_search(&workspace.samples_root, "modes/explicit.png", 48, 16);
    write_png_for_search(&workspace.samples_root, "modes/files_a.png", 8, 8);
    write_png_for_search(&workspace.samples_root, "modes/files_b.png", 8, 8);
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let explicit_item = ImportManifestItem {
        source: "modes/explicit.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("explicit slots".to_string()),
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
                        width: 16,
                        height: 16,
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
                        x: 16,
                        y: 0,
                        width: 16,
                        height: 16,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "e2".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 32,
                        y: 0,
                        width: 16,
                        height: 16,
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
                frames: vec!["e0".to_string(), "e1".to_string(), "e2".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let files_item = ImportManifestItem {
        source: "modes/files_a.png".to_string(),
        files: Some(vec![shiori_api::FileSpec {
            role: FileRole::Attachment,
            source: "modes/files_b.png".to_string(),
            name: Some("files_b.png".to_string()),
        }]),
        metadata: Some(MetadataFields {
            title: Some("files slots".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Files,
            grid: None,
            empty_keys: None,
            frames: Some(vec![
                FrameSpec {
                    key: "k0".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: None,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "k1".to_string(),
                    source_file: Some(FileRole::Attachment),
                    source_file_ordinal: None,
                    rect: None,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
            ]),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["k0".to_string(), "k1".to_string()],
                fps: Some(8.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let manifest = ImportManifest {
        items: vec![
            explicit_item,
            files_item,
            samples::sample_manifest_item(SampleCode::A),
            samples::sample_manifest_item(SampleCode::D),
        ],
    };
    let (_job, imported) = import_manifest(&mut admin, &root_id, manifest);
    assert_eq!(imported.len(), 4);
    let explicit_id = imported[0].asset_id.clone();
    let files_id = imported[1].asset_id.clone();
    let grid_id = imported[2].asset_id.clone();
    let single_id = imported[3].asset_id.clone();
    wait_index_ready(&workspace.library, 4);

    let ids = |client: &mut ApiClient, filters: SearchFilters| -> Vec<String> {
        let result = search(client, None, filters, Some(50), None, None).expect("mode search");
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
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Files),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Grid),
                ..SearchFilters::default()
            }
        ),
        vec![grid_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Single),
                ..SearchFilters::default()
            }
        ),
        vec![single_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(3),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(2),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 8,
                    height: 8,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    let explicit_combined = search(
        &mut admin,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Explicit),
            slot_count: Some(3),
            cell_size: Some(Size {
                width: 16,
                height: 16,
            }),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("explicit combined search");
    assert_eq!(search_ids(&explicit_combined), vec![explicit_id.clone()]);
    let explicit_card = &explicit_combined.items[0];
    assert_eq!(
        explicit_card.facts.frame_structure_mode,
        FrameStructureMode::Explicit
    );
    assert_eq!(explicit_card.facts.slot_count, 3);
    assert_eq!(explicit_card.facts.cell_width, Some(16));
    assert_eq!(explicit_card.facts.cell_height, Some(16));
    for field in ["frame_structure_mode", "slot_count", "cell_size"] {
        assert!(
            explicit_card
                .reasons
                .iter()
                .any(|reason| reason.field == field),
            "missing filter reason {field}: {:?}",
            explicit_card.reasons
        );
    }
    let files_combined = search(
        &mut admin,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Files),
            slot_count: Some(2),
            cell_size: Some(Size {
                width: 8,
                height: 8,
            }),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("files combined search");
    assert_eq!(search_ids(&files_combined), vec![files_id.clone()]);
    let files_card = &files_combined.items[0];
    assert_eq!(
        files_card.facts.frame_structure_mode,
        FrameStructureMode::Files
    );
    assert_eq!(files_card.facts.slot_count, 2);
    assert_eq!(files_card.facts.cell_width, Some(8));
    assert_eq!(files_card.facts.cell_height, Some(8));
    for field in ["frame_structure_mode", "slot_count", "cell_size"] {
        assert!(
            files_card
                .reasons
                .iter()
                .any(|reason| reason.field == field),
            "missing filter reason {field}: {:?}",
            files_card.reasons
        );
    }
    // Mismatched combinations must not match either positive asset.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                slot_count: Some(2),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                cell_size: Some(Size {
                    width: 8,
                    height: 8,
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
                frame_structure_mode: Some(FrameStructureMode::Files),
                slot_count: Some(3),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Files),
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        sorted(ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(3),
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        )),
        vec![explicit_id]
    );

    proc.stop();
}
