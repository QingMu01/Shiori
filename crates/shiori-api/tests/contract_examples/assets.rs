use super::support::*;
use super::*;

#[test]
fn asset_and_version_dtos() {
    let asset: AssetView = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "asset_class": "frame_sequence",
        "lifecycle": { "status": "active" },
        "placement": { "path": "/" },
        "current_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "selected_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "metadata_revision": 1,
        "metadata": {
            "revision": 1,
            "fields": {
                "title": "向上爆发",
                "summary": "灰白能量从下向上展开的序列",
                "description": "向上爆发系列，灰白能量从底部向上展开。",
                "tags": ["向上爆发", "灰白", "爆发"]
            },
            "field_sources": {
                "title": { "kind": "import", "written_at": "2026-12-17T10:00:00Z" },
                "summary": { "kind": "import", "written_at": "2026-12-17T10:00:00Z" },
                "description": { "kind": "import", "written_at": "2026-12-17T10:00:00Z" },
                "tags": { "kind": "import", "written_at": "2026-12-17T10:00:00Z" }
            },
            "history": [{
                "revision": 1,
                "at": "2026-12-17T10:00:00Z",
                "source": { "kind": "import", "written_at": "2026-12-17T10:00:00Z" },
                "changes": [
                    { "field": "title", "before": null, "after": "向上爆发" },
                    { "field": "tags", "before": null, "after": ["向上爆发", "灰白", "爆发"] }
                ]
            }]
        },
        "version": {
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_number": 1,
            "origin": "import",
            "created_at": "2026-12-17T10:00:00Z",
            "created_by": { "kind": "human", "principal_id": "local-admin" },
            "file_refs": [{
                "role": "primary",
                "name": "upward_burst.png",
                "mime": "image/png",
                "blob_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "size_bytes": 1234
            }],
            "technical_facts": {
                "mime": "image/png",
                "size_bytes": 1234,
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "source_width": 256,
                "source_height": 128,
                "has_alpha_channel": true,
                "total_pixel_count": 32768,
                "transparent_pixel_count": 20000,
                "is_fully_opaque": false
            },
            "frame_map": {
                "mode": "grid",
                "grid": {
                    "columns": 4,
                    "rows": 2,
                    "origin": [0, 0],
                    "cell": [64, 64],
                    "gap": [0, 0],
                    "order": "row_major"
                },
                "frames": [
                    { "key": "f00", "index": 0, "source_file": "primary", "rect": { "x": 0, "y": 0, "width": 64, "height": 64 }, "empty": false },
                    { "key": "f04", "index": 4, "source_file": "primary", "rect": { "x": 0, "y": 64, "width": 64, "height": 64 }, "empty": false },
                    { "key": "f07", "index": 7, "source_file": "primary", "rect": { "x": 192, "y": 64, "width": 64, "height": 64 }, "empty": true }
                ]
            },
            "sequences": [{
                "name": "default",
                "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
                "fps": 12.0,
                "loop": false
            }],
            "default_sequence": "default",
            "frame_structure_summary": {
                "mode": "grid",
                "slot_count": 8,
                "empty_slot_count": 1,
                "cell_width": 64,
                "cell_height": 64,
                "playback_frame_count": 7,
                "fps": 12.0,
                "loop": false,
                "default_sequence": "default"
            }
        },
        "created_at": "2026-12-17T10:00:00Z",
        "updated_at": "2026-12-17T10:00:00Z"
    }));
    assert_eq!(asset.version.frame_structure_summary.slot_count, 8);
    assert_eq!(
        asset.version.frame_structure_summary.playback_frame_count,
        Some(7)
    );

    let get: AssetsGetResult = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000099",
            "ok": false,
            "error": {
                "code": "not_found",
                "message": "asset not found",
                "retryable": false,
                "details": {}
            }
        }],
        "success_count": 0,
        "failure_count": 1,
        "status": "failed"
    }));
    assert_eq!(
        get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
}

#[test]
fn metadata_trash_restore_and_replace_dtos() {
    let update_params: UpdateMetadataParams = roundtrip(json!({
        "dry_run": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 1,
            "expected_version": "018f4c2a-0000-7000-8000-000000000002",
            "patch": {
                "title": "灰白向上爆发",
                "tags_add": ["向上爆发"],
                "tags_remove": ["能量"]
            }
        }]
    }));
    assert_eq!(update_params.items[0].expected_metadata_revision, 1);

    let update_result: UpdateMetadataResult = roundtrip(json!({
        "dry_run": false,
        "atomic": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": true,
            "applied": true,
            "status": "updated",
            "changed_fields": ["title", "tags"],
            "metadata_revision": 2
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    assert_eq!(update_result.items[0].changed_fields.len(), 2);

    let stale: UpdateMetadataResult = roundtrip(json!({
        "dry_run": false,
        "atomic": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": false,
            "error": {
                "code": "stale_revision",
                "message": "metadata revision changed",
                "retryable": false,
                "details": {
                    "current": {
                        "metadata_revision": 3,
                        "metadata": {
                            "revision": 3,
                            "fields": { "title": "人工标题" }
                        }
                    }
                }
            },
            "applied": false,
            "status": "failed",
            "changed_fields": []
        }],
        "success_count": 0,
        "failure_count": 1,
        "status": "failed"
    }));
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );

    let replace_params: ReplaceContentParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "expected_version": "018f4c2a-0000-7000-8000-000000000002",
        "root_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "source": "a/upward_burst.png",
        "dry_run": true
    }));
    assert_eq!(replace_params.source, "a/upward_burst.png");

    let replace_result: ReplaceContentResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "dry_run": true,
        "applied": false,
        "previous_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "current_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "plan": {
            "asset_class": "static_image",
            "technical_facts": {
                "mime": "image/png",
                "size_bytes": 1234,
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "source_width": 64,
                "source_height": 64,
                "has_alpha_channel": true,
                "total_pixel_count": 4096,
                "transparent_pixel_count": 0,
                "is_fully_opaque": true
            },
            "frame_map": {
                "mode": "single",
                "frames": [{
                    "key": "f00",
                    "index": 0,
                    "source_file": "primary",
                    "rect": { "x": 0, "y": 0, "width": 64, "height": 64 },
                    "empty": false
                }]
            },
            "sequences": [],
            "frame_structure_summary": {
                "mode": "single",
                "slot_count": 1,
                "empty_slot_count": 0,
                "cell_width": 64,
                "cell_height": 64
            }
        },
        "warnings": []
    }));
    assert!(replace_result.plan.is_some());

    let _: LifecycleBatchParams = roundtrip(json!({
        "dry_run": false,
        "items": [{ "asset_id": "018f4c2a-0000-7000-8000-000000000001" }]
    }));
    let lifecycle: LifecycleBatchResult = roundtrip(json!({
        "dry_run": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": true,
            "applied": true,
            "changed": true,
            "status": "trashed",
            "lifecycle": {
                "status": "trashed",
                "trashed_at": "2026-12-17T10:10:00Z",
                "purge_after": "2026-12-24T10:10:00Z"
            },
            "purge_after": "2026-12-24T10:10:00Z"
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    assert_eq!(lifecycle.items[0].status, LifecycleItemStatus::Trashed);
}

#[test]
fn contract_assets_get_examples() {
    let get: AssetsGetResult = contract_result(R22);
    let asset = get.items[0].asset.as_ref().expect("asset");
    assert_eq!(asset.metadata_revision, 1);
    assert!(asset.metadata.fields.relations.is_empty());
    assert!(asset.metadata.fields.collections.is_empty());
    // Core normalizes rows written before review tracking, so the contract
    // example always carries an explicit status.
    assert_eq!(
        asset.metadata.field_sources["title"].review_status,
        Some(ReviewStatus::Accepted)
    );
    assert_eq!(
        asset.metadata.history[0].source.review_status,
        Some(ReviewStatus::Accepted)
    );

    let missing: AssetsGetResult = contract_result(R23);
    assert_eq!(
        missing.items[0].error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let params: AssetsGetParams = roundtrip(json!({
        "items": [{ "asset_id": "018f4c2a-0000-7000-8000-000000000001" }],
        "include_suggestions": true
    }));
    assert_eq!(params.include_suggestions, Some(true));
}

#[test]
fn machine_suggestions_dto() {
    let get: AssetsGetResult = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": true,
            "suggestions": {
                "semantic": {
                    "summary": "灰白能量从下向上展开",
                    "description": "长序列分段聚合结果",
                    "tags": ["向上爆发", "灰白"],
                    "applicable_scenes": ["受击"],
                    "avoid_scenes": [],
                    "stage_hints": { "start_frame": "f00", "peak_frame": 4 },
                    "confidence": 0.87,
                    "coverage": "partial",
                    "frames_seen": ["f00", "f01", "f04"]
                },
                "source": {
                    "provider_id": "stub",
                    "model": "vision-model",
                    "model_version": "2026-01",
                    "input_digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                },
                "ocr_frame_count": 3
            }
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    let suggestions = get.items[0].suggestions.as_ref().expect("suggestions");
    let semantic = suggestions.semantic.as_ref().expect("semantic");
    assert_eq!(semantic.coverage, SuggestionCoverageState::Partial);
    assert_eq!(
        semantic
            .stage_hints
            .as_ref()
            .expect("stage hints")
            .peak_frame,
        Some(StageHint::Label(4))
    );
    assert_eq!(suggestions.ocr_frame_count, Some(3));
    assert_eq!(
        suggestions.source.as_ref().expect("source").model,
        "vision-model"
    );

    // A full-coverage suggestion may omit every optional key.
    let minimal: MachineSuggestions = roundtrip(json!({
        "semantic": {
            "tags": [],
            "applicable_scenes": [],
            "avoid_scenes": [],
            "coverage": "full",
            "frames_seen": ["f00"]
        }
    }));
    assert_eq!(
        minimal.semantic.expect("semantic").coverage,
        SuggestionCoverageState::Full
    );
    assert!(minimal.source.is_none());
    assert_eq!(
        serde_json::to_value(StageHints {
            start_frame: Some(StageHint::FrameKey("f00".to_string())),
            peak_frame: Some(StageHint::Label(3)),
            fade_frame: None,
        })
        .unwrap(),
        json!({ "start_frame": "f00", "peak_frame": 3 })
    );
}

#[test]
fn relation_and_collection_fields_in_metadata() {
    let fields: MetadataFields = roundtrip(json!({
        "title": "向上爆发",
        "tags": ["向上爆发"],
        "relations": [
            { "kind": "alternative_to", "asset_id": "018f4c2a-0000-7000-8000-000000000002" },
            { "kind": "variant_of", "asset_id": "018f4c2a-0000-7000-8000-000000000003" }
        ],
        "collections": ["018f4c2a-0000-7000-8000-0000000000c1"]
    }));
    assert_eq!(fields.relations[1].kind, RelationKind::VariantOf);
    assert_eq!(
        fields.collections,
        vec!["018f4c2a-0000-7000-8000-0000000000c1".to_string()]
    );
    assert_eq!(
        serde_json::to_value(MetadataFields::default()).unwrap(),
        json!({})
    );

    for (kind, text) in [
        (RelationKind::VariantOf, "variant_of"),
        (RelationKind::AlternativeTo, "alternative_to"),
        (RelationKind::References, "references"),
        (RelationKind::DerivedFrom, "derived_from"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(text));
        assert_eq!(kind.as_str(), text);
    }
    let future: RelationRef =
        serde_json::from_value(json!({ "kind": "future_kind", "asset_id": "a" }))
            .expect("unknown relation kind must decode");
    assert_eq!(future.kind, RelationKind::Unknown);
    assert_eq!(future.kind.as_str(), "unknown");
}

#[test]
fn field_source_review_fields() {
    let promoted: FieldSource = roundtrip(json!({
        "kind": "system",
        "written_at": "2026-12-19T10:00:00Z",
        "policy": "tag_promotion",
        "promotion_batch": "auto",
        "based_on_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "review_status": "unreviewed"
    }));
    assert_eq!(promoted.review_status, Some(ReviewStatus::Unreviewed));
    assert_eq!(promoted.promotion_batch.as_deref(), Some("auto"));

    let accepted: FieldSource = roundtrip(json!({
        "kind": "ai",
        "principal_id": "agent-claude",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "adapter": "mcp",
        "written_at": "2026-12-19T10:00:00Z",
        "review_status": "accepted",
        "reviewed_at": "2026-12-19T10:05:00Z",
        "reviewer_id": "local-admin"
    }));
    assert_eq!(accepted.reviewer_id.as_deref(), Some("local-admin"));

    // Rows persisted before review tracking decode without the new keys and
    // stay identical when re-encoded.
    let legacy: FieldSource = serde_json::from_value(json!({
        "kind": "import",
        "written_at": "2026-12-17T10:00:00Z"
    }))
    .expect("legacy field source must decode");
    assert_eq!(legacy.review_status, None);
    assert_eq!(legacy.policy, None);
    assert_eq!(
        serde_json::to_value(legacy).unwrap(),
        json!({ "kind": "import", "written_at": "2026-12-17T10:00:00Z" })
    );

    // An unrecognized status decodes to the sentinel, which re-encodes as
    // `unknown` rather than echoing the foreign value.
    let future: FieldSource = serde_json::from_value(json!({
        "kind": "ai",
        "written_at": "2026-12-19T10:00:00Z",
        "review_status": "future_state"
    }))
    .expect("unknown review status must decode");
    assert_eq!(future.review_status, Some(ReviewStatus::Unknown));
    for (status, text) in [
        (ReviewStatus::Unreviewed, "unreviewed"),
        (ReviewStatus::Accepted, "accepted"),
    ] {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(text));
        assert_eq!(status.as_str(), text);
    }
}
