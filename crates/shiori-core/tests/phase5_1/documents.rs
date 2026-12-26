use super::support::*;
use super::*;

#[test]
fn documents_tables_subtitles_locations_search_and_acl() {
    let mut ws = Workspace::start();
    ws.write(
        "docs/notes.md",
        b"# Title Heading\n\nFirst paragraph alpha here.\n\nSecond paragraph has beta.\n",
    );
    ws.write(
        "docs/data.csv",
        b"name,word\r\nA,alpha\r\nB,beta\r\nalpha,gamma\r\n",
    );
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "Hello 世界".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    ws.write("docs/utf16.txt", &utf16);
    ws.write(
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    ws.write(
        "docs/subs.vtt",
        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nvtt alpha\n",
    );
    ws.write(
        "docs/subs.ass",
        b"[Script Info]\nTitle: test\n\n[Events]\nFormat: Layer, Start, End, Style, Actor, Text\nDialogue: 0,0:00:01.00,0:00:03.00,Default,Narrator,{\\b1}ass alpha\n",
    );
    ws.write(
        "docs/page.html",
        b"<html><head><script>evil()</script></head><body><h1>Hello Heading</h1><p>Hello Static <b>World</b></p><a href=\"https://example.com\" onclick=\"bad()\">Link Text</a><img src=\"x.png\"></body></html>",
    );
    ws.write(
        "docs/vector.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Vector Title</title><script>alert(1)</script><text x=\"1.5\" y=\"2\" onclick=\"x()\">Vector Text</text><a href=\"https://example.com\"><text>Link Text</text></a><desc>Vector Desc</desc></svg>",
    );

    let plan = ws.plan(vec![
        item("docs/notes.md"),
        item("docs/data.csv"),
        item("docs/utf16.txt"),
        item("docs/subs.srt"),
        item("docs/subs.vtt"),
        item("docs/subs.ass"),
        item("docs/page.html"),
        item("docs/vector.svg"),
    ]);
    assert_eq!(plan.success_count, 8, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let id = |index: usize| commit.items[index].asset_id.clone().unwrap();
    let version = |index: usize| commit.items[index].version_id.clone().unwrap();

    let md = ws.get_asset(&id(0));
    assert_eq!(md.asset_class, AssetClass::Document);
    assert_eq!(md.version.frame_map.mode, FrameStructureMode::None);
    assert_eq!(md.version.frame_structure_summary.slot_count, 0);
    let md_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(0),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(2),
            units_cursor: None,
        })
        .expect("inspect md");
    assert_eq!(md_inspect.profile.format_id, "markdown");
    assert_eq!(md_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(md_inspect.units_summary.total, 3);
    assert_eq!(md_inspect.units_summary.kinds.get("heading"), Some(&1));
    let page1 = md_inspect.units.as_ref().expect("units page");
    assert_eq!(page1.items.len(), 2);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: id(0),
            version_id: None,
            kind: None,
            limit: Some(2),
            cursor: Some(cursor),
        })
        .expect("units page2");
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    // Locators include heading/paragraph structure; segmented reading on a unit.
    let heading = md_inspect.units.as_ref().unwrap().items[0].clone();
    assert_eq!(heading.kind, "heading");
    assert_eq!(heading.locator["line_start"], json!(1));
    assert_eq!(heading.locator["line_end"], json!(1));
    assert!(heading.locator.get("line").is_none());
    let paragraph = md_inspect.units.as_ref().unwrap().items[1].clone();
    assert_eq!(paragraph.kind, "paragraph");
    assert_eq!(paragraph.locator["kind"], json!("paragraph"));
    let read = ws
        .admin
        .content_read_unit(&ContentReadUnitParams {
            asset_id: id(0),
            version_id: None,
            unit_id: paragraph.unit_id.clone(),
            offset: Some(0),
            max_chars: Some(5),
        })
        .expect("read unit");
    assert_eq!(read.chars_returned, 5);
    assert!(read.truncated);
    assert_eq!(read.text, "First");
    let read_rest = ws
        .admin
        .content_read_unit(&ContentReadUnitParams {
            asset_id: id(0),
            version_id: None,
            unit_id: paragraph.unit_id.clone(),
            offset: Some(5),
            max_chars: Some(100),
        })
        .expect("read rest");
    assert!(!read_rest.truncated);
    assert!(read_rest.text.starts_with(" paragraph alpha"));
    let bad_read = expect_api_error(ws.admin.content_read_unit(&ContentReadUnitParams {
        asset_id: id(0),
        version_id: None,
        unit_id: paragraph.unit_id.clone(),
        offset: Some(100000),
        max_chars: None,
    }));
    assert_eq!(bad_read.code, ErrorCode::InvalidRequest);
    let md_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(0),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(64),
            limit: Some(10),
            ..Default::default()
        })
        .expect("md preview");
    assert_eq!(md_preview.kind, ContentPreviewKind::DocumentText);
    assert!(!md_preview.blocks.is_empty());
    assert!(
        md_preview
            .blocks
            .iter()
            .all(|block| !block.text.contains("<script"))
    );

    // CSV cells: alpha appears in two different cells with stable locators.
    let csv_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(1),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("inspect csv");
    assert_eq!(csv_inspect.profile.format_id, "csv");
    let alpha_units: Vec<&ContentUnitView> = csv_inspect
        .units
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|unit| unit.text_preview.as_deref() == Some("alpha"))
        .collect();
    assert_eq!(alpha_units.len(), 2);
    assert_eq!(alpha_units[0].locator["cell"], json!("B2"));
    assert_eq!(alpha_units[1].locator["cell"], json!("A4"));
    let csv_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(1),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("csv preview");
    assert_eq!(csv_preview.kind, ContentPreviewKind::Table);
    assert_eq!(csv_preview.sheets[0].rows[1], vec!["A", "alpha"]);
    assert_eq!(csv_preview.sheets[0].columns, 2);

    // UTF-16 text decoded.
    let utf16_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(2),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect utf16");
    assert_eq!(utf16_inspect.profile.format_id, "plain_text");
    assert_eq!(
        utf16_inspect.units.unwrap().items[0]
            .text_preview
            .as_deref(),
        Some("Hello 世界")
    );

    // Subtitles: cues carry time locators and preview filters by time_ms.
    let srt_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(3),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect srt");
    assert_eq!(srt_inspect.profile.format_id, "srt");
    let units = srt_inspect.units.unwrap().items;
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].locator["start_ms"], json!(1000));
    assert_eq!(units[1].locator["start_ms"], json!(5000));
    let srt_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(3),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("srt preview");
    assert_eq!(srt_preview.kind, ContentPreviewKind::Subtitles);
    assert_eq!(srt_preview.cues.len(), 1);
    assert_eq!(srt_preview.cues[0].start_ms, 1000);
    assert!(srt_preview.cues[0].text.contains("alpha first"));
    assert!(!srt_preview.truncated);
    let vtt_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(4),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect vtt");
    assert_eq!(vtt_inspect.profile.format_id, "webvtt");
    assert_eq!(
        vtt_inspect.units.unwrap().items[0].locator["start_ms"],
        json!(1000)
    );
    let ass_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(5),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect ass");
    assert_eq!(ass_inspect.profile.format_id, "ass");
    assert_eq!(
        ass_inspect.units.unwrap().items[0].text_preview.as_deref(),
        Some("ass alpha")
    );

    assert_html_and_svg_static_text(&mut ws, &id(6), &id(7));
    assert_document_search_and_facets(&mut ws, &id(1));

    // Independent access rule hides the markdown document from another principal.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "hidden-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![id(1)]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("acl-csv"),
        )
        .expect("set rule");
    let opened = ApiClient::open_session(
        &ws.runtime,
        &OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "hidden-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        },
    )
    .expect("open ai session");
    let mut ai = ApiClient::connect_data(&ws.runtime, opened.token).expect("connect ai");
    let hidden_error = expect_api_error(ai.content_inspect(&ContentInspectParams {
        asset_id: id(0),
        version_id: None,
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(hidden_error.code, ErrorCode::NotFound);
    assert!(
        expect_api_error(ai.content_units(&ContentUnitsParams {
            asset_id: id(0),
            version_id: None,
            kind: None,
            limit: None,
            cursor: None,
        }))
        .code
            == ErrorCode::NotFound
    );
    assert!(
        expect_api_error(ai.content_preview(&ContentPreviewParams {
            asset_id: id(0),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        }))
        .code
            == ErrorCode::NotFound
    );
    let allowed = ai
        .content_inspect(&ContentInspectParams {
            asset_id: id(1),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("allowed inspect");
    assert_eq!(allowed.profile.format_id, "csv");
    let ai_search = ai
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("ai search");
    assert_eq!(ai_search.items.len(), 1);
    assert_eq!(ai_search.items[0].asset_id, id(1));
    // Version parameter stays scoped to the asset.
    let wrong_version = expect_api_error(ai.content_inspect(&ContentInspectParams {
        asset_id: id(1),
        version_id: Some(version(0)),
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(wrong_version.code, ErrorCode::NotFound);
    ws.stop();
}

fn assert_html_and_svg_static_text(ws: &mut Workspace, html_id: &str, svg_id: &str) {
    let (html_id, svg_id) = (html_id.to_string(), svg_id.to_string());
    // HTML / SVG static text only, active content stripped.
    let html_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: html_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect html");
    let html_units = html_inspect.units.unwrap();
    let html_texts: Vec<&str> = html_units
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert!(html_texts.contains(&"Hello Heading"));
    assert!(html_texts.contains(&"Hello Static World"));
    assert!(html_texts.contains(&"Link Text"));
    for forbidden in ["evil", "bad()", "https://", "<script"] {
        assert!(
            html_units.items.iter().all(|unit| !unit
                .text_preview
                .as_deref()
                .unwrap_or("")
                .contains(forbidden)
                && !unit.locator.to_string().contains(forbidden)),
            "HTML leaked {forbidden}"
        );
    }
    let html_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: html_id.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("html preview");
    assert!(
        html_preview
            .blocks
            .iter()
            .all(|block| !block.text.contains("evil") && !block.text.contains("<script"))
    );
    let svg_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: svg_id,
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect svg");
    let svg_units = svg_inspect.units.unwrap();
    let svg_texts: Vec<&str> = svg_units
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert!(svg_texts.contains(&"Vector Title"));
    assert!(svg_texts.contains(&"Vector Text"));
    assert!(svg_texts.contains(&"Vector Desc"));
    for forbidden in ["alert", "https://", "onclick", "<script"] {
        assert!(
            svg_units.items.iter().all(|unit| !unit
                .text_preview
                .as_deref()
                .unwrap_or("")
                .contains(forbidden)),
            "SVG leaked {forbidden}"
        );
    }
}

fn assert_document_search_and_facets(ws: &mut Workspace, csv_id: &str) {
    let csv_id = csv_id.to_string();
    // Search "alpha" on CSV returns both cell locations; SRT returns both cues.
    let csv_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters {
                format_id: Some("csv".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("csv search");
    assert_eq!(csv_search.items.len(), 1, "csv search: {csv_search:?}");
    let card = &csv_search.items[0];
    let locations = card.content_locations.as_ref().expect("csv locations");
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0].locator["cell"], json!("B2"));
    assert_eq!(locations[1].locator["cell"], json!("A4"));
    assert!(
        locations
            .iter()
            .all(|location| location.snippet.contains("alpha"))
    );
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Content)
    );
    let srt_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters {
                format_id: Some("srt".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("srt search");
    assert_eq!(srt_search.items.len(), 1);
    let srt_locs = srt_search.items[0].content_locations.as_ref().unwrap();
    assert_eq!(srt_locs.len(), 2);
    let starts: Vec<i64> = srt_locs
        .iter()
        .map(|loc| loc.locator["start_ms"].as_i64().unwrap())
        .collect();
    assert_eq!(starts, vec![1000, 5000]);
    // Format filters and facets support new asset classes and format identity.
    let structured = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                asset_class: Some(AssetClass::Document),
                format_subtype: Some("csv".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("structured search");
    assert_eq!(structured.items.len(), 1);
    assert_eq!(structured.items[0].asset_id, csv_id);
    let facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::Document),
                ..SearchFilters::default()
            }),
            fields: Some(vec![
                "asset_class".to_string(),
                "format_id".to_string(),
                "format_subtype".to_string(),
                "transparent".to_string(),
                "has_alpha_channel".to_string(),
            ]),
        })
        .expect("facets");
    let format_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "format_id")
        .unwrap();
    assert!(format_facet.values.iter().any(|value| value.value == "csv"));
    assert!(format_facet.values.iter().any(|value| value.value == "srt"));
    for name in ["transparent", "has_alpha_channel"] {
        let field = facets
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap();
        assert!(field.values.is_empty(), "{name}: {field:?}");
        assert_eq!(field.unknown_count, 8, "{name}: {field:?}");
    }
    // Frame-only filters must not match non-frame documents via fake zero facts.
    let no_match = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                slot_count: Some(1),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("slot count filter");
    assert!(no_match.items.is_empty());
    let no_transparent = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                transparent: Some(false),
                asset_class: Some(AssetClass::Document),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("transparent filter");
    assert!(no_transparent.items.is_empty());
}

// ---------------------------------------------------------------------------
// PDF, ZIP, opaque formats, tool-missing degradation and limits
// ---------------------------------------------------------------------------
