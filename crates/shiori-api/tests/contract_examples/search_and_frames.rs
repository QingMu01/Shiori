use super::support::*;
use super::*;

#[test]
fn search_facets_previews_content_dtos() {
    let search_params: SearchParams = roundtrip(json!({
        "query": "向上爆发",
        "filters": {
            "transparent": true,
            "cell_size": { "width": 64, "height": 64 },
            "playback_frame_count": 7,
            "fps": 12.0,
            "loop": false
        },
        "limit": 10,
        "preview": {
            "kind": "contact_sheet",
            "background": "checkerboard",
            "inline": true
        },
        "result_level": "asset"
    }));
    assert_eq!(search_params.filters.transparent, Some(true));
    assert_eq!(search_params.filters.loop_play, Some(false));

    let search_result: SearchResult = roundtrip(json!({
        "interpretation": {
            "raw_query": "向上爆发",
            "terms": ["向上爆发"],
            "explicit_filters": {
                "transparent": true,
                "cell_size": { "width": 64, "height": 64 },
                "playback_frame_count": 7,
                "fps": 12.0,
                "loop": false
            },
            "parsed_constraints": {},
            "effective_filters": {
                "transparent": true,
                "cell_size": { "width": 64, "height": 64 },
                "playback_frame_count": 7,
                "fps": 12.0,
                "loop": false
            },
            "soft_intents": [
                { "kind": "direction", "value": "up", "term": "向上" },
                { "kind": "effect", "value": "burst", "term": "爆发" }
            ],
            "alias_matches": [
                { "canonical": "向上爆发", "matched": "向上爆发" }
            ],
            "frame_direction": "up"
        },
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "asset_class": "frame_sequence",
            "title": "向上爆发",
            "summary": "灰白能量从下向上展开的序列",
            "tags": ["向上爆发", "灰白", "爆发"],
            "facts": {
                "source_width": 256,
                "source_height": 128,
                "cell_width": 64,
                "cell_height": 64,
                "frame_structure_mode": "grid",
                "slot_count": 8,
                "empty_slot_count": 1,
                "playback_frame_count": 7,
                "fps": 12.0,
                "loop": false,
                "has_alpha_channel": true,
                "transparent_pixel_count": 20000,
                "is_fully_opaque": false
            },
            "matched_sequence": "default",
            "reasons": [
                { "kind": "lexical", "field": "title", "detail": "title matches 向上爆发" },
                { "kind": "filter", "field": "playback_frame_count", "detail": "default sequence has 7 frames" }
            ],
            "processing": {
                "previews": "ready",
                "search_index": "ready",
                "derived_paused": false
            },
            "preview_ref": {
                "preview_id": "pv_0123456789abcdef0123456789abcdef",
                "kind": "contact_sheet",
                "background": "checkerboard",
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002"
            }
        }],
        "index_generation": 7,
        "retrieval": {
            "modes_used": ["lexical"],
            "coverage": {
                "total_active": 4,
                "lexical_indexed": 4,
                "semantic_indexed": 0,
                "derived_features_indexed": 4,
                "text_vector_indexed": 0,
                "visual_vector_indexed": 0
            },
            "notes": ["semantic vectors are not configured"]
        },
        "has_more": false,
        "truncated": false,
        "truncation_reasons": [],
        "suggestions": []
    }));
    assert_eq!(search_result.items[0].facts.slot_count, 8);
    assert_eq!(search_result.items[0].facts.playback_frame_count, Some(7));

    let frame_card: SearchCard = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "asset_class": "frame_sequence",
        "tags": ["向上爆发"],
        "facts": {
            "source_width": 256,
            "source_height": 128,
            "frame_structure_mode": "grid",
            "slot_count": 8,
            "empty_slot_count": 1,
            "has_alpha_channel": true,
            "transparent_pixel_count": 20000,
            "is_fully_opaque": false
        },
        "matched_sequence": "default",
        "matched_frame_key": "f02",
        "result_level": "frame",
        "frame_key": "f02",
        "sequence": "default",
        "frame_index": 2,
        "frame_label": 3,
        "time_ms": 166.66666666666666,
        "reasons": [
            { "kind": "frame", "field": "stage", "detail": "frame f02 is the requested peak frame from derived" },
            { "kind": "rerank", "field": "score", "detail": "fused=0.016393 evidence=0.6000 final=0.046393" }
        ],
        "processing": { "previews": "ready", "search_index": "ready", "derived_paused": false }
    }));
    assert_eq!(frame_card.frame_key.as_deref(), Some("f02"));
    assert_eq!(frame_card.frame_label, Some(3));
    assert_eq!(frame_card.result_level, Some(SearchResultLevel::Frame));

    let facets: FacetsListResult = roundtrip(json!({
        "fields": [{
            "name": "asset_class",
            "value_type": "enum",
            "values": [
                { "value": "frame_sequence", "aliases": [], "count": 3 },
                { "value": "static_image", "aliases": [], "count": 1 }
            ],
            "unknown_count": 0
        }],
        "index_generation": 7
    }));
    assert_eq!(facets.fields[0].values[0].count, 3);

    let preview_params: PreviewsGetParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "kind": "filmstrip",
        "sequence": "default",
        "background": "dark"
    }));
    assert_eq!(preview_params.kind, PreviewKind::Filmstrip);

    let manifest: PreviewManifest = roundtrip(json!({
        "preview_id": "pv_0123456789abcdef0123456789abcdef",
        "kind": "filmstrip",
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "sequence": "default",
        "background": "dark",
        "width": 448,
        "height": 80,
        "processor": { "id": "shiori-frame-preview", "version": "1" },
        "frames": [{
            "index": 0,
            "label": 1,
            "frame_key": "f00",
            "empty": false,
            "time_ms": 0.0,
            "source_rect": { "x": 0, "y": 0, "width": 64, "height": 64 },
            "preview_rect": { "x": 0, "y": 16, "width": 64, "height": 64 },
            "fingerprint": "fp_example",
            "pixel_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        }]
    }));
    assert_eq!(manifest.frames[0].label, 1);

    let preview_read: PreviewReadResult = roundtrip(json!({
        "preview": manifest,
        "mime": "image/png",
        "byte_length": 128,
        "image_sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "data_base64": "iVBORw0KGgo="
    }));
    assert_eq!(preview_read.mime, "image/png");

    let content: ContentReadResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "file_role": "primary",
        "name": "upward_burst.png",
        "mime": "image/png",
        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "total_size": 1234,
        "offset": 0,
        "bytes_returned": 1234,
        "truncated": false,
        "encoding": "base64",
        "data_base64": "iVBORw0KGgo="
    }));
    assert_eq!(content.file_role, FileRole::Primary);
    assert_eq!(content.ordinal, 0);
    assert!(
        serde_json::to_value(&content)
            .unwrap()
            .get("ordinal")
            .is_none()
    );

    let content_ordinal: ContentReadResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "file_role": "attachment",
        "ordinal": 2,
        "name": "page2.png",
        "mime": "image/png",
        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "total_size": 1234,
        "offset": 0,
        "bytes_returned": 1234,
        "truncated": false,
        "encoding": "base64",
        "data_base64": "iVBORw0KGgo="
    }));
    assert_eq!(content_ordinal.ordinal, 2);

    let content_params: ContentReadParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "file_role": "attachment",
        "ordinal": 2,
        "offset": 0,
        "max_bytes": 1048576
    }));
    assert_eq!(content_params.max_bytes, Some(1048576));
    assert_eq!(content_params.ordinal, Some(2));
    let default_params: ContentReadParams =
        serde_json::from_value(json!({ "asset_id": "asset" })).expect("defaults");
    assert_eq!(default_params.ordinal, None);
}

#[test]
fn frame_modes_multifile_and_playback_dtos() {
    let manifest: ImportManifest = roundtrip(json!({
        "items": [{
            "source": "page1.png",
            "files": [
                { "role": "attachment", "source": "page2.png", "name": "page2.png" },
                { "role": "texture", "source": "page3.png" }
            ],
            "metadata": { "title": "显式帧" },
            "frame_structure": {
                "mode": "explicit",
                "frames": [
                    {
                        "key": "f00",
                        "source_file": "primary",
                        "rect": { "x": 0, "y": 0, "width": 8, "height": 12 },
                        "rotated": true,
                        "trim": { "x": 1, "y": 2, "width": 12, "height": 8 },
                        "source_size": { "width": 20, "height": 16 },
                        "pivot": { "x": 10, "y": 8 },
                        "empty": false
                    },
                    { "key": "f01", "source_file": "attachment", "source_file_ordinal": 2, "rect": { "x": 0, "y": 0, "width": 4, "height": 4 }, "empty": true }
                ],
                "sequences": [{
                    "name": "default",
                    "frames": ["f00", "f01"],
                    "frame_durations_ms": [100, 250],
                    "loop": true,
                    "pivot": { "x": 10, "y": 8 }
                }]
            }
        }]
    }));
    let explicit = manifest.items[0]
        .frame_structure
        .as_ref()
        .unwrap()
        .frames
        .as_ref()
        .unwrap();
    assert_eq!(explicit[0].rotated, Some(true));
    assert_eq!(
        explicit[0].source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(explicit[0].pivot, Some(Point { x: 10, y: 8 }));
    assert_eq!(explicit[1].source_file_ordinal, Some(2));
    assert_eq!(
        manifest.items[0].files.as_ref().unwrap()[1].role,
        FileRole::Texture
    );

    let replace_params: ReplaceContentParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "expected_version": "018f4c2a-0000-7000-8000-000000000002",
        "root_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "source": "page1.png",
        "files": [{ "role": "attachment", "source": "page2.png" }],
        "frame_structure": {
            "mode": "files",
            "frames": [
                { "key": "p0", "source_file": "primary", "rect": { "x": 0, "y": 0, "width": 8, "height": 8 } },
                { "key": "p1", "source_file": "attachment" }
            ],
            "sequences": [{
                "name": "default",
                "frames": ["p0", "p1"],
                "frame_durations_ms": [80, 120],
                "loop": false
            }]
        },
        "dry_run": true
    }));
    assert_eq!(replace_params.files.as_ref().unwrap().len(), 1);

    let facts = json!({
        "mime": "image/png",
        "size_bytes": 1234,
        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "source_width": 32,
        "source_height": 16,
        "has_alpha_channel": true,
        "total_pixel_count": 512,
        "transparent_pixel_count": 0,
        "is_fully_opaque": true
    });
    let file_ref: FileRefView = roundtrip(json!({
        "role": "attachment",
        "ordinal": 2,
        "name": "page2.png",
        "mime": "image/png",
        "blob_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "size_bytes": 1234,
        "technical_facts": facts
    }));
    assert_eq!(file_ref.ordinal, 2);
    assert_eq!(file_ref.technical_facts.as_ref().unwrap().source_width, 32);
    let zero_ordinal: FileRefView = roundtrip(json!({
        "role": "primary",
        "name": "page1.png",
        "mime": "image/png",
        "blob_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "size_bytes": 1234
    }));
    assert_eq!(zero_ordinal.ordinal, 0);
    assert!(
        serde_json::to_value(&zero_ordinal)
            .unwrap()
            .get("ordinal")
            .is_none()
    );

    let summary: FrameStructureSummary = roundtrip(json!({
        "mode": "explicit",
        "slot_count": 2,
        "empty_slot_count": 1,
        "cell_width": 20,
        "cell_height": 16,
        "playback_frame_count": 2,
        "frame_durations_ms": [100, 250],
        "total_duration_ms": 350.0,
        "loop": true,
        "default_sequence": "default"
    }));
    assert_eq!(summary.total_duration_ms, Some(350.0));

    let manifest_preview: PreviewManifest = roundtrip(json!({
        "preview_id": "pv_0123456789abcdef0123456789abcdef",
        "kind": "frame",
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "background": "light",
        "width": 36,
        "height": 48,
        "processor": { "id": "shiori-frame-preview", "version": "1" },
        "frames": [{
            "index": 0,
            "label": 1,
            "frame_key": "f00",
            "empty": false,
            "source_rect": { "x": 0, "y": 0, "width": 8, "height": 12 },
            "preview_rect": { "x": 8, "y": 24, "width": 20, "height": 16 },
            "fingerprint": "fp1_example",
            "pixel_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "source_file": "attachment",
            "source_file_ordinal": 1,
            "rotated": true,
            "trim": { "x": 1, "y": 2, "width": 12, "height": 8 },
            "source_size": { "width": 20, "height": 16 },
            "pivot": { "x": 10, "y": 8 }
        }]
    }));
    assert_eq!(
        manifest_preview.frames[0].source_file,
        Some(FileRole::Attachment)
    );
    assert_eq!(manifest_preview.frames[0].source_file_ordinal, 1);

    let facts_card: SearchFacts = roundtrip(json!({
        "source_width": 32,
        "source_height": 16,
        "cell_width": 20,
        "cell_height": 16,
        "frame_structure_mode": "files",
        "slot_count": 2,
        "empty_slot_count": 0,
        "playback_frame_count": 2,
        "frame_durations_ms": [80, 120],
        "total_duration_ms": 200.0,
        "loop": false,
        "has_alpha_channel": true,
        "transparent_pixel_count": 0,
        "is_fully_opaque": true
    }));
    assert_eq!(facts_card.total_duration_ms, Some(200.0));
}

#[test]
fn search_and_analysis_scope_dtos() {
    let params: SearchParams = roundtrip(json!({
        "query": "",
        "filters": {
            "missing_fields": ["relations", "collections"],
            "collection_ids": ["018f4c2a-0000-7000-8000-0000000000c1"],
            "series": "向上爆发"
        }
    }));
    assert_eq!(params.filters.series.as_deref(), Some("向上爆发"));
    assert_eq!(params.filters.collection_ids.as_ref().unwrap().len(), 1);

    let mut card: SearchCard = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "asset_class": "frame_sequence",
        "title": "向上爆发",
        "series": "向上爆发",
        "tags": ["向上爆发"],
        "relations": [
            { "kind": "alternative_to", "asset_id": "018f4c2a-0000-7000-8000-000000000002" },
            { "kind": "variant_of", "asset_id": "018f4c2a-0000-7000-8000-000000000003" }
        ],
        "facts": {
            "source_width": 256,
            "source_height": 128,
            "cell_width": 64,
            "cell_height": 64,
            "frame_structure_mode": "grid",
            "slot_count": 8,
            "empty_slot_count": 1,
            "has_alpha_channel": true,
            "transparent_pixel_count": 30402,
            "is_fully_opaque": false
        },
        "reasons": [],
        "processing": { "previews": "ready", "search_index": "ready", "derived_paused": false }
    }));
    assert_eq!(card.series.as_deref(), Some("向上爆发"));
    assert_eq!(card.relations.len(), 2);
    // Cards without a series or relations omit both keys.
    card.series = None;
    card.relations.clear();
    let encoded = serde_json::to_value(&card).unwrap();
    assert!(encoded.get("series").is_none());
    assert!(encoded.get("relations").is_none());

    let by_collection: AnalysisBatchParams = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
        "retry_failed": false
    }));
    assert_eq!(
        by_collection.collection_id.as_deref(),
        Some("018f4c2a-0000-7000-8000-0000000000c1")
    );
    assert_eq!(by_collection.asset_class, None);
    let _: AnalysisBatchParams =
        roundtrip(json!({ "task_kind": "ocr", "asset_class": "static_image" }));
    let _: AnalysisCoverageParams = roundtrip(json!({
        "asset_ids": ["018f4c2a-0000-7000-8000-000000000001"],
        "collection_id": "018f4c2a-0000-7000-8000-0000000000c1"
    }));
    let minimal: AnalysisCoverageResult = roundtrip(json!({
        "total_active": 0,
        "authoritative_descriptions": { "covered": 0, "total": 0 },
        "authoritative_tags": { "covered": 0, "total": 0 },
        "machine_suggestions": { "assets_with_suggestions": 0, "total": 0 },
        "tasks": [],
        "visual_partial_sequences": [],
        "ocr_partial_sequences": [],
        "semantic_partial_sequences": []
    }));
    assert_eq!(minimal.collection_id, None);
}
