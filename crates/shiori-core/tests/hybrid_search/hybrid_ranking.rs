use super::corpus::*;
use super::provider_stub::*;
use super::support::*;
use super::*;

#[test]
#[allow(clippy::type_complexity)]
fn hybrid_frame_level_results_stage_hints_collapse_and_pagination() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "n_red_up"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let target = assets.get("n_gray_up_bottom").unwrap().clone();

    set_settings(&mut admin, 10_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::VisualEmbedding, TaskKind::SemanticAnalysis],
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::SemanticAnalysis,
        true,
        true,
        Some("stub"),
    );
    let semantic_job = run_analysis_batch(
        &mut admin,
        TaskKind::SemanticAnalysis,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(
        semantic_job.status,
        JobStatus::Succeeded,
        "{semantic_job:?}"
    );
    let visual_job = run_analysis_batch(
        &mut admin,
        TaskKind::VisualEmbedding,
        std::slice::from_ref(&target.asset_id),
    );
    assert_eq!(visual_job.status, JobStatus::Succeeded, "{visual_job:?}");
    wait_vector_coverage(&mut admin, 0, 1);

    let peak = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame peak search");
    assert!(!peak.items.is_empty());
    assert!(
        peak.retrieval
            .modes_used
            .contains(&RetrievalMode::FrameIndex)
    );
    assert!(
        peak.retrieval
            .modes_used
            .contains(&RetrievalMode::VisualVector)
    );
    let first = &peak.items[0];
    assert_eq!(first.asset_id, target.asset_id);
    assert_eq!(first.version_id, target.version_id);
    assert_eq!(first.result_level, Some(SearchResultLevel::Frame));
    assert_eq!(first.frame_key.as_deref(), Some("f03"));
    assert_eq!(first.sequence.as_deref(), Some("default"));
    assert_eq!(first.frame_index, Some(3));
    assert_eq!(first.frame_label, Some(4));
    assert!((first.time_ms.unwrap() - 250.0).abs() < 1e-6);
    assert_eq!(first.matched_frame_key.as_deref(), Some("f03"));
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Frame
                && reason.field == "stage"
                && reason.detail.contains("semantic_hint")),
        "reasons: {:?}",
        first.reasons
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Derived)
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::VisualVector)
    );
    assert!(
        first
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Rerank)
    );
    // Frame identities are unique and adjacent playback positions are
    // collapsed within one asset/sequence.
    let mut seen = std::collections::HashSet::new();
    for card in &peak.items {
        assert!(
            seen.insert((card.asset_id.clone(), card.frame_key.clone())),
            "duplicate frame card: {card:?}"
        );
    }
    let mut positions: Vec<u32> = peak
        .items
        .iter()
        .filter(|card| card.asset_id == target.asset_id)
        .filter_map(|card| card.frame_index)
        .collect();
    positions.sort();
    for pair in positions.windows(2) {
        assert!(
            pair[1] - pair[0] > 1,
            "adjacent frames were not collapsed: {positions:?}"
        );
    }

    let start = search_with(
        &mut admin,
        Some("start frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame start search");
    assert_eq!(start.items[0].frame_key.as_deref(), Some("f00"));
    assert_eq!(start.items[0].time_ms, Some(0.0));
    assert!(
        start.items[0]
            .reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Frame && reason.detail.contains("start"))
    );

    let fade = search_with(
        &mut admin,
        Some("fade frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame fade search");
    assert_eq!(fade.items[0].frame_key.as_deref(), Some("f06"));
    assert!((fade.items[0].time_ms.unwrap() - 500.0).abs() < 1e-6);

    // Asset-level grouping for the same query returns one card with the best
    // frame and no frame-level extension fields.
    let asset_level = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        None,
    )
    .expect("asset peak search");
    assert_eq!(asset_level.items.len(), 1);
    let card = &asset_level.items[0];
    assert_eq!(card.asset_id, target.asset_id);
    assert_eq!(card.matched_frame_key.as_deref(), Some("f03"));
    assert!(card.result_level.is_none());
    assert!(card.frame_key.is_none());

    // Stable frame-level pagination and cursor binding to result_level.
    let full = search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(50),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame full");
    assert!(full.items.len() >= 3);
    let mut collected = Vec::new();
    let mut cursor = None;
    loop {
        let page = search_with(
            &mut admin,
            Some("gray-white upward burst"),
            missing_metadata_filter(),
            Some(2),
            cursor.clone(),
            Some(SearchResultLevel::Frame),
        )
        .expect("frame page");
        for card in &page.items {
            collected.push((
                card.asset_id.clone(),
                card.frame_key.clone(),
                card.frame_index,
                card.sequence.clone(),
            ));
        }
        if !page.has_more {
            break;
        }
        cursor = page.next_cursor.clone();
        assert!(cursor.is_some());
    }
    let full_keys: Vec<(String, Option<String>, Option<u32>, Option<String>)> = full
        .items
        .iter()
        .map(|card| {
            (
                card.asset_id.clone(),
                card.frame_key.clone(),
                card.frame_index,
                card.sequence.clone(),
            )
        })
        .collect();
    assert_eq!(collected, full_keys);
    let cursor_page = search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(2),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("first frame page");
    let next = cursor_page.next_cursor.expect("next cursor");
    let error = expect_api_error(search_with(
        &mut admin,
        Some("gray-white upward burst"),
        missing_metadata_filter(),
        Some(2),
        Some(next),
        Some(SearchResultLevel::Asset),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], "invalid_cursor");

    // Frame-level cards still attach numbered previews and resource references.
    let previewed = search_with(
        &mut admin,
        Some("peak frame gray-white upward burst"),
        missing_metadata_filter(),
        Some(1),
        None,
        Some(SearchResultLevel::Frame),
    )
    .expect("frame preview search");
    let preview_card = &previewed.items[0];
    // Preview request is optional; request one explicitly through the API.
    let with_preview = admin
        .assets_search(&SearchParams {
            query: Some("peak frame gray-white upward burst".to_string()),
            filters: missing_metadata_filter(),
            limit: Some(1),
            cursor: None,
            preview: Some(SearchPreviewRequest {
                kind: PreviewKind::Filmstrip,
                background: None,
                inline: Some(true),
                columns: None,
                max_size: None,
            }),
            result_level: Some(SearchResultLevel::Frame),
        })
        .expect("frame inline preview search");
    let card = &with_preview.items[0];
    assert_eq!(card.frame_key, preview_card.frame_key);
    assert!(card.preview_ref.is_some());
    let inline = card.inline_preview.as_ref().expect("inline preview");
    assert_eq!(inline.preview.kind, PreviewKind::Filmstrip);
    assert_eq!(inline.preview.frames.len(), 7);
    assert_eq!(inline.preview.frames[3].label, 4);
    assert_eq!(inline.preview.frames[3].frame_key, "f03");

    let invalid_level = expect_api_error(admin.call_value(
        "assets.search",
        json!({ "query": "x", "result_level": "sequence" }),
        None,
    ));
    assert_eq!(invalid_level.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_level.details["field"], "result_level");
    workspace.stop_core();
}

#[test]
fn hybrid_no_result_suggestions_and_explicit_override_echo() {
    let mut workspace = make_workspace();
    let specs: Vec<CorpusAsset> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| spec.key == "n_gray_up_bottom")
        .collect();
    let mut admin = workspace.start_core();
    import_asset_specs(&mut admin, &workspace.root, &specs);

    let filters = SearchFilters {
        transparent: Some(false),
        missing_fields: Some(vec!["title".to_string()]),
        ..SearchFilters::default()
    };
    let empty = search_with(
        &mut admin,
        Some("7帧 12fps 单次 透明 cell 512x512"),
        filters.clone(),
        Some(10),
        None,
        None,
    )
    .expect("no result search");
    assert!(empty.items.is_empty());
    let interpretation = &empty.interpretation;
    assert_eq!(
        interpretation.raw_query.as_deref(),
        Some("7帧 12fps 单次 透明 cell 512x512")
    );
    assert_eq!(interpretation.parsed_constraints.transparent, Some(true));
    assert_eq!(
        interpretation.parsed_constraints.playback_frame_count,
        Some(7)
    );
    assert_eq!(interpretation.parsed_constraints.fps, Some(12.0));
    assert_eq!(interpretation.parsed_constraints.loop_play, Some(false));
    assert_eq!(
        interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 512,
            height: 512
        })
    );
    assert_eq!(interpretation.explicit_filters, filters);
    assert_eq!(interpretation.effective_filters.transparent, Some(false));
    assert_eq!(
        interpretation.effective_filters.cell_size,
        Some(Size {
            width: 512,
            height: 512
        })
    );
    assert_eq!(
        interpretation.effective_filters.missing_fields,
        Some(vec!["title".to_string()])
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax explicit filter transparent")),
        "suggestions: {:?}",
        empty.suggestions
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax parsed constraint cell_size")),
        "suggestions: {:?}",
        empty.suggestions
    );
    assert!(
        empty
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Relax parsed constraint playback_frame_count")),
        "suggestions: {:?}",
        empty.suggestions
    );
    for suggestion in &empty.suggestions {
        let lower = suggestion.to_lowercase();
        assert!(!lower.contains("trash"));
        assert!(!lower.contains("deleted"));
        assert!(!lower.contains("bypass"));
    }
    assert!(!empty.retrieval.notes.is_empty());
    assert_eq!(empty.retrieval.coverage.total_active, 1);

    let no_terms = search_with(
        &mut admin,
        Some("不存在的关键词zzz"),
        SearchFilters::default(),
        Some(10),
        None,
        None,
    )
    .expect("term no result");
    assert!(no_terms.items.is_empty());
    assert!(
        no_terms
            .suggestions
            .iter()
            .any(|suggestion| suggestion.contains("fewer or more general")),
        "suggestions: {:?}",
        no_terms.suggestions
    );
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// Retrieval evaluation harness
// ---------------------------------------------------------------------------

#[test]
fn hybrid_preview_modes_share_card_order_and_numbering() {
    let mut workspace = make_workspace();
    let specs: Vec<CorpusAsset> = corpus_specs(&workspace.root)
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                "named_upward" | "named_en" | "named_red" | "n_gray_up_bottom" | "n_opaque_static"
            )
        })
        .collect();
    let mut admin = workspace.start_core();
    let _assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    wait_until("preview modes index coverage", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("preview modes coverage search");
        (result.retrieval.coverage.derived_features_indexed >= specs.len() as u64
            && result.retrieval.coverage.lexical_indexed >= specs.len() as u64
            && outbox_drained(&workspace.library))
        .then_some(())
    });

    let card_order = |result: &SearchResult| -> Vec<(String, String)> {
        result
            .items
            .iter()
            .map(|card| (card.asset_id.clone(), card.version_id.clone()))
            .collect()
    };
    let frame_order = |result: &SearchResult| -> Vec<(String, String, Option<String>)> {
        result
            .items
            .iter()
            .map(|card| {
                (
                    card.asset_id.clone(),
                    card.version_id.clone(),
                    card.frame_key.clone(),
                )
            })
            .collect()
    };
    let assert_numbering = |result: &SearchResult, expected_kind: PreviewKind| {
        let mut preview_by_asset: HashMap<String, String> = HashMap::new();
        for (position, card) in result.items.iter().enumerate() {
            let preview_ref = card.preview_ref.as_ref().unwrap_or_else(|| {
                panic!("missing preview_ref at card {}: {card:?}", position + 1)
            });
            let inline = card.inline_preview.as_ref().unwrap_or_else(|| {
                panic!("missing inline preview at card {}: {card:?}", position + 1)
            });
            assert_eq!(preview_ref.kind, expected_kind);
            assert_eq!(inline.preview.kind, expected_kind);
            assert_eq!(preview_ref.preview_id, inline.preview.preview_id);
            assert_eq!(preview_ref.asset_id, card.asset_id);
            assert_eq!(preview_ref.version_id, card.version_id);
            assert_eq!(inline.preview.asset_id, card.asset_id);
            assert_eq!(inline.preview.version_id, card.version_id);
            if let Some(existing) =
                preview_by_asset.insert(card.asset_id.clone(), preview_ref.preview_id.clone())
            {
                assert_eq!(
                    existing, preview_ref.preview_id,
                    "cards for the same asset must share the same preview id"
                );
            }
            assert!(!inline.preview.frames.is_empty());
            for (index, frame) in inline.preview.frames.iter().enumerate() {
                assert_eq!(frame.index, index as u32, "preview frame index");
                assert_eq!(frame.label, index as u32 + 1, "preview frame label");
                assert!(!frame.frame_key.is_empty());
            }
            if let Some(matched_frame) = &card.matched_frame_key
                && let Some(frame) = inline
                    .preview
                    .frames
                    .iter()
                    .find(|frame| &frame.frame_key == matched_frame)
            {
                assert_eq!(frame.label, frame.index + 1);
                if let Some(frame_index) = card.frame_index {
                    assert_eq!(
                        frame_index, frame.index,
                        "card frame_index must match preview numbering"
                    );
                }
                if let Some(frame_label) = card.frame_label {
                    assert_eq!(
                        frame_label, frame.label,
                        "card frame_label must match preview numbering"
                    );
                }
            }
        }
    };

    // Asset-level query returning multiple named sequences: both modes must
    // keep identical card order, index generation and numbering.
    let contact = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::ContactSheet,
    );
    let film = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::Filmstrip,
    );
    assert!(
        contact.items.len() >= 2,
        "expected multiple cards: {contact:?}"
    );
    assert_eq!(contact.index_generation, film.index_generation);
    assert_eq!(card_order(&contact), card_order(&film));
    assert_eq!(contact.retrieval.modes_used, film.retrieval.modes_used);
    assert_numbering(&contact, PreviewKind::ContactSheet);
    assert_numbering(&film, PreviewKind::Filmstrip);
    for (contact_card, film_card) in contact.items.iter().zip(&film.items) {
        let contact_frames: Vec<(&str, u32, u32)> = contact_card
            .inline_preview
            .as_ref()
            .expect("contact inline")
            .preview
            .frames
            .iter()
            .map(|frame| (frame.frame_key.as_str(), frame.index, frame.label))
            .collect();
        let film_frames: Vec<(&str, u32, u32)> = film_card
            .inline_preview
            .as_ref()
            .expect("film inline")
            .preview
            .frames
            .iter()
            .map(|frame| (frame.frame_key.as_str(), frame.index, frame.label))
            .collect();
        assert_eq!(
            contact_frames, film_frames,
            "same asset must expose the same numbered frame mapping in both preview modes"
        );
    }

    // Structured search includes both sequences and a static asset; filmstrip
    // has no preview for the static item, but card order stays identical.
    let contact_all = search_preview_mode(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::ContactSheet,
    );
    let film_all = search_preview_mode(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(SearchResultLevel::Asset),
        PreviewKind::Filmstrip,
    );
    assert_eq!(contact_all.items.len(), specs.len());
    assert_eq!(contact_all.index_generation, film_all.index_generation);
    assert_eq!(card_order(&contact_all), card_order(&film_all));
    assert_numbering(&contact_all, PreviewKind::ContactSheet);
    for card in &film_all.items {
        if card.facts.frame_structure_mode == FrameStructureMode::Single {
            assert!(card.preview_ref.is_none());
            assert!(card.inline_preview.is_none());
        } else {
            assert!(card.preview_ref.is_some());
            assert!(card.inline_preview.is_some());
        }
    }
    assert!(film_all.truncated);
    assert!(
        film_all
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_unavailable")
    );

    // Frame-level results: ranking/order is independent of preview mode and
    // each card's frame_label/frame_index maps to the numbered preview frame.
    let contact_frames = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Frame),
        PreviewKind::ContactSheet,
    );
    let film_frames = search_preview_mode(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(SearchResultLevel::Frame),
        PreviewKind::Filmstrip,
    );
    assert!(!contact_frames.items.is_empty());
    assert_eq!(
        contact_frames.index_generation,
        film_frames.index_generation
    );
    assert_eq!(frame_order(&contact_frames), frame_order(&film_frames));
    assert_numbering(&contact_frames, PreviewKind::ContactSheet);
    assert_numbering(&film_frames, PreviewKind::Filmstrip);
    for card in &contact_frames.items {
        assert_eq!(card.result_level, Some(SearchResultLevel::Frame));
        assert!(card.frame_key.is_some());
        assert!(card.frame_label.is_some());
    }
    workspace.stop_core();
}

#[test]
fn single_cjk_query_soft_intent_and_structured_guard() {
    let mut workspace = make_workspace();
    let specs = corpus_specs(&workspace.root);
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    wait_until("derived features", || {
        let result = admin
            .assets_search(&SearchParams::default())
            .expect("coverage search");
        (result.retrieval.coverage.derived_features_indexed >= 12).then_some(())
    });

    let red = search_with(
        &mut admin,
        Some("红"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("single-char red query");
    let red_ids: Vec<&str> = red
        .items
        .iter()
        .map(|card| card.asset_id.as_str())
        .collect();
    assert!(
        red_ids.contains(&assets["n_red_up"].asset_id.as_str()),
        "red query must match derived red asset: {:?}",
        red.items
    );
    assert!(
        red_ids.contains(&assets["named_red"].asset_id.as_str()),
        "red query must match named red asset: {:?}",
        red.items
    );
    for key in ["n_blue_up", "n_gray_up_bottom", "named_upward"] {
        assert!(
            !red_ids.contains(&assets[key].asset_id.as_str()),
            "red query included {}: {:?}",
            key,
            red.items
        );
    }

    let gray = search_with(
        &mut admin,
        Some("灰"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("single-char gray query");
    let gray_ids: Vec<&str> = gray
        .items
        .iter()
        .map(|card| card.asset_id.as_str())
        .collect();
    assert!(
        gray_ids.contains(&assets["n_gray_up_bottom"].asset_id.as_str()),
        "gray query must match derived gray-white asset: {:?}",
        gray.items
    );
    assert!(
        gray_ids.contains(&assets["named_upward"].asset_id.as_str()),
        "gray query must match named gray-white asset: {:?}",
        gray.items
    );
    for key in ["n_red_up", "n_blue_up", "named_red"] {
        assert!(
            !gray_ids.contains(&assets[key].asset_id.as_str()),
            "gray query included {}: {:?}",
            key,
            gray.items
        );
    }

    let unknown = search_with(
        &mut admin,
        Some("龙"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("unknown single-char query");
    assert!(
        unknown.items.is_empty(),
        "unknown single-char query must not degrade to all active assets: {:?}",
        unknown.items
    );
    assert!(!unknown.suggestions.is_empty());

    // Omitted or blank query remains a structured filter search.
    let all = search_with(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("structured all");
    assert_eq!(all.items.len(), 12);
    let mut sorted_ids: Vec<String> = all.items.iter().map(|card| card.asset_id.clone()).collect();
    let mut expected_ids = sorted_ids.clone();
    expected_ids.sort();
    assert_eq!(sorted_ids, expected_ids);
    sorted_ids.clear();

    let blank = search_with(
        &mut admin,
        Some("   "),
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("blank query with explicit filters");
    assert!(!blank.items.is_empty());
    assert!(
        blank
            .items
            .iter()
            .all(|card| card.facts.transparent_pixel_count > 0)
    );
    workspace.stop_core();
}

#[test]
fn search_cursor_validation_precedes_paid_query_embeddings() {
    let mut workspace = make_workspace();
    let server = StubServer::start();
    let all_specs = corpus_specs(&workspace.root);
    let specs: Vec<CorpusAsset> = all_specs
        .into_iter()
        .filter(|spec| matches!(spec.key, "n_gray_up_bottom" | "named_upward"))
        .collect();
    let mut admin = workspace.start_core();
    let assets = import_asset_specs(&mut admin, &workspace.root, &specs);
    let ids: Vec<String> = specs
        .iter()
        .map(|spec| assets[spec.key].asset_id.clone())
        .collect();
    set_settings(&mut admin, 100_000, 2);
    configure_provider(
        &mut admin,
        &server,
        1,
        vec![TaskKind::TextEmbedding, TaskKind::VisualEmbedding],
    );
    set_policy(
        &mut admin,
        TaskKind::TextEmbedding,
        true,
        true,
        Some("stub"),
    );
    set_policy(
        &mut admin,
        TaskKind::VisualEmbedding,
        true,
        true,
        Some("stub"),
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::TextEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    assert_eq!(
        run_analysis_batch(&mut admin, TaskKind::VisualEmbedding, &ids).status,
        JobStatus::Succeeded
    );
    wait_vector_coverage(&mut admin, 2, 2);

    let first = search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        None,
        None,
    )
    .expect("first page");
    let valid_cursor = first.next_cursor.clone().expect("has_more cursor");
    assert!(first.has_more);

    let total_calls_before = server.calls().len();
    let usage_before = db_count(&workspace.library, "analysis_usage");
    let outbound_before = db_count(&workspace.library, "analysis_outbound_log");

    let malformed = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some("not-a-cursor".to_string()),
        None,
    ));
    assert_eq!(malformed.code, ErrorCode::InvalidRequest);
    assert_eq!(malformed.details["field"], "cursor");
    assert_eq!(malformed.details["reason"], "invalid_cursor");

    let query_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(query_mismatch.details["reason"], "invalid_cursor");
    let limit_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(2),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(limit_mismatch.details["reason"], "invalid_cursor");
    let filter_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        missing_metadata_filter(),
        Some(1),
        Some(valid_cursor.clone()),
        None,
    ));
    assert_eq!(filter_mismatch.details["reason"], "invalid_cursor");
    let level_mismatch = expect_api_error(search_with(
        &mut admin,
        Some("灰白向上爆发"),
        SearchFilters::default(),
        Some(1),
        Some(valid_cursor),
        Some(SearchResultLevel::Frame),
    ));
    assert_eq!(level_mismatch.details["reason"], "invalid_cursor");

    assert_eq!(
        server.calls().len(),
        total_calls_before,
        "invalid cursors must not invoke the provider"
    );
    assert_eq!(db_count(&workspace.library, "analysis_usage"), usage_before);
    assert_eq!(
        db_count(&workspace.library, "analysis_outbound_log"),
        outbound_before
    );
    workspace.stop_core();
}
