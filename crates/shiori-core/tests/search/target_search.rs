use super::support::*;
use super::*;

#[test]
fn search_target_scenario_interpretation_pagination_and_validation() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "search-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let filters = target_filters();
    let result = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        None,
    )
    .expect("target search");
    assert_eq!(result.items.len(), 1, "only A should match: {result:?}");
    let card = &result.items[0];
    let a = assets.get(&SampleCode::A).unwrap();
    assert_eq!(card.asset_id, a.asset_id);
    assert_eq!(card.version_id, a.version_id);
    assert_eq!(card.asset_class, AssetClass::FrameSequence);
    assert_eq!(card.title.as_deref(), Some("向上爆发"));
    assert_eq!(card.tags, vec!["向上爆发", "灰白", "爆发"]);
    assert_eq!(card.facts.source_width, 256);
    assert_eq!(card.facts.source_height, 128);
    assert_eq!(card.facts.cell_width, Some(64));
    assert_eq!(card.facts.cell_height, Some(64));
    assert_eq!(card.facts.frame_structure_mode, FrameStructureMode::Grid);
    assert_eq!(card.facts.slot_count, 8);
    assert_eq!(card.facts.empty_slot_count, 1);
    assert_eq!(card.facts.playback_frame_count, Some(7));
    assert_eq!(card.facts.fps, Some(12.0));
    assert_eq!(card.facts.loop_play, Some(false));
    assert!(card.facts.has_alpha_channel);
    assert_eq!(card.facts.transparent_pixel_count, 30402);
    assert!(!card.facts.is_fully_opaque);
    assert_eq!(card.matched_sequence.as_deref(), Some("default"));
    assert!(card.preview_ref.is_none());
    assert!(card.inline_preview.is_none());
    assert!(
        card.reasons
            .iter()
            .any(|r| r.kind == shiori_api::HitReasonKind::Lexical
                && r.field == "title"
                && !r.detail.is_empty())
    );
    for field in [
        "transparent",
        "cell_size",
        "playback_frame_count",
        "fps",
        "loop",
    ] {
        assert!(
            card.reasons
                .iter()
                .any(|r| r.kind == shiori_api::HitReasonKind::Filter
                    && r.field == field
                    && !r.detail.is_empty()),
            "missing filter reason for {field}: {:?}",
            card.reasons
        );
    }
    assert_eq!(
        card.processing.search_index,
        shiori_api::ProcessingState::Ready
    );
    assert_eq!(card.processing.previews, shiori_api::ProcessingState::Ready);
    assert!(!card.processing.derived_paused);

    assert_eq!(result.interpretation.raw_query.as_deref(), Some("向上爆发"));
    assert_eq!(result.interpretation.terms, vec!["向上爆发"]);
    assert_eq!(result.interpretation.explicit_filters, filters);
    assert_eq!(result.interpretation.effective_filters, filters);
    assert_eq!(
        result.retrieval.modes_used,
        vec![shiori_api::RetrievalMode::Lexical]
    );
    assert_eq!(result.retrieval.coverage.total_active, 4);
    assert_eq!(result.retrieval.coverage.lexical_indexed, 4);
    assert_eq!(result.retrieval.coverage.text_vector_indexed, 0);
    assert_eq!(result.retrieval.coverage.visual_vector_indexed, 0);
    assert!(!result.retrieval.notes.is_empty());
    assert!(result.index_generation >= 1);
    assert!(!result.has_more);
    assert!(result.next_cursor.is_none());
    assert!(!result.truncated);
    assert!(result.truncation_reasons.is_empty());
    assert!(result.suggestions.is_empty());

    // No-query structured search sorts by asset_id ascending and paginates stably.
    let structured_filters = SearchFilters {
        asset_class: Some(AssetClass::FrameSequence),
        ..SearchFilters::default()
    };
    let all = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(10),
        None,
        None,
    )
    .expect("structured search");
    assert_eq!(all.items.len(), 3);
    let mut expected_ids: Vec<String> = [SampleCode::A, SampleCode::B, SampleCode::C]
        .iter()
        .map(|code| assets.get(code).unwrap().asset_id.clone())
        .collect();
    expected_ids.sort();
    assert_eq!(search_ids(&all), expected_ids);
    assert!(all.interpretation.raw_query.is_none());
    assert!(all.interpretation.terms.is_empty());
    assert!(all.retrieval.modes_used.is_empty());

    let mut collected = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = search(
            &mut data,
            None,
            structured_filters.clone(),
            Some(1),
            cursor.clone(),
            None,
        )
        .expect("page");
        pages += 1;
        if page.has_more {
            assert!(page.truncated);
            assert!(
                page.truncation_reasons
                    .iter()
                    .any(|reason| reason == "page_limit")
            );
            assert!(page.next_cursor.is_some());
        }
        collected.extend(search_ids(&page));
        if !page.has_more {
            assert!(page.next_cursor.is_none());
            break;
        }
        cursor = page.next_cursor;
        assert!(pages < 5);
    }
    assert_eq!(collected.len(), 3);
    assert_eq!(collected, expected_ids);

    // Invalid cursor and parameter validation.
    let bad_cursor = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(1),
        Some("not-a-cursor".to_string()),
        None,
    );
    let error = expect_api_error(bad_cursor);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );

    let first_page = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(1),
        None,
        None,
    )
    .expect("first page");
    let cursor_value = first_page.next_cursor.expect("cursor");
    let cross_query = search(
        &mut data,
        Some("向上爆发"),
        structured_filters.clone(),
        Some(1),
        Some(cursor_value.clone()),
        None,
    );
    let error = expect_api_error(cross_query);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let cross_limit = search(
        &mut data,
        None,
        structured_filters,
        Some(2),
        Some(cursor_value),
        None,
    );
    let error = expect_api_error(cross_limit);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );

    let error = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "transparency": true } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("transparency")
    );
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );

    for limit in [0u32, 51] {
        let error = expect_api_error(search(
            &mut data,
            None,
            SearchFilters::default(),
            Some(limit),
            None,
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("field").and_then(Value::as_str),
            Some("limit")
        );
    }

    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Frame,
            background: None,
            inline: None,
            columns: None,
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: None,
            columns: Some(4),
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("columns")
    );
    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: None,
            columns: Some(17),
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("columns")
    );

    proc.stop();
}
