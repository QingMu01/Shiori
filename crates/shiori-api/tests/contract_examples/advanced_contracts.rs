use super::support::*;
use super::*;

#[test]
fn content_lifecycle_stage3_dtos_roundtrip() {
    let detect_params: DetectFrameStructureParams = roundtrip(json!({
        "root_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "source": "atlas/upward_burst.png"
    }));
    assert!(detect_params.upload_id.is_none());
    let detect_result: DetectFrameStructureResult = roundtrip(json!({
        "source": "atlas/upward_burst.png",
        "source_width": 256,
        "source_height": 128,
        "source_sha256": "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d",
        "candidates": [{
            "candidate_id": "description",
            "source_kind": "atlas_description",
            "label": "atlas description",
            "confidence": 0.95,
            "frame_structure": {
                "mode": "explicit",
                "frames": [{ "key": "f00", "rect": { "x": 0, "y": 0, "width": 64, "height": 64 } }],
                "sequences": [{ "name": "default", "frames": ["f00"], "fps": 12.0, "loop": false }]
            },
            "frame_structure_summary": {
                "mode": "explicit",
                "slot_count": 1,
                "empty_slot_count": 0,
                "cell_width": 64,
                "cell_height": 64,
                "playback_frame_count": 1,
                "fps": 12.0,
                "loop": false,
                "total_duration_ms": 83.33333333333333,
                "default_sequence": "default"
            },
            "warnings": []
        }, {
            "candidate_id": "detected-1",
            "source_kind": "detected",
            "label": "alpha projection 4x2",
            "confidence": 0.86,
            "frame_structure": {
                "mode": "grid",
                "grid": { "columns": 4, "rows": 2, "origin": [0, 0], "cell": [64, 64], "gap": [0, 0], "order": "row_major" },
                "empty_keys": ["f07"],
                "sequences": [{ "name": "default", "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"], "fps": 12.0, "loop": false }]
            },
            "frame_structure_summary": {
                "mode": "grid",
                "slot_count": 8,
                "empty_slot_count": 1,
                "cell_width": 64,
                "cell_height": 64,
                "playback_frame_count": 7,
                "fps": 12.0,
                "loop": false,
                "total_duration_ms": 583.3333333333334,
                "default_sequence": "default"
            },
            "warnings": [{ "code": "timing_assumed", "message": "timing defaults to 12 FPS and non-looping; adjust before import", "details": {} }]
        }, {
            "candidate_id": "single",
            "source_kind": "single",
            "label": "single image",
            "confidence": 0.1,
            "frame_structure": { "mode": "single" },
            "frame_structure_summary": { "mode": "single", "slot_count": 1, "empty_slot_count": 0, "cell_width": 256, "cell_height": 128 },
            "warnings": []
        }]
    }));
    assert_eq!(
        detect_result.candidates[1].source_kind,
        FrameStructureCandidateSource::Detected
    );

    let set_params: SetFrameStructureParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "expected_version": "018f4c2a-0000-7000-8000-000000000002",
        "frame_structure": { "mode": "single" },
        "dry_run": true
    }));
    assert_eq!(set_params.dry_run, Some(true));
    let set_result: SetFrameStructureResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "dry_run": true,
        "applied": false,
        "changed": true,
        "status": "would_update",
        "previous_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "current_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "plan": {
            "asset_class": "frame_sequence",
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
            "frame_map": { "mode": "grid", "frames": [] },
            "sequences": [],
            "frame_structure_summary": { "mode": "grid", "slot_count": 8, "empty_slot_count": 1 }
        },
        "diff": {
            "changed": true,
            "mode_changed": false,
            "grid_changed": false,
            "frame_keys_added": [],
            "frame_keys_removed": [],
            "frames_changed": [{ "frame_key": "f00", "fields": ["rect"] }],
            "frames_reordered": false,
            "sequences_added": [],
            "sequences_removed": [],
            "sequences_changed": [{ "name": "default", "fields": ["fps"] }]
        },
        "warnings": []
    }));
    assert_eq!(set_result.status, SetFrameStructureStatus::WouldUpdate);

    let move_params: MoveAssetsParams = roundtrip(json!({
        "dry_run": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_version": "018f4c2a-0000-7000-8000-000000000002",
            "expected_placement": { "path": "/" },
            "placement": { "path": "/characters/hero/idle" }
        }]
    }));
    assert_eq!(move_params.items[0].placement.path, "/characters/hero/idle");
    let move_result: MoveAssetsResult = roundtrip(json!({
        "dry_run": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": true,
            "applied": false,
            "changed": true,
            "status": "would_move",
            "placement": { "path": "/characters/hero/idle" }
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    assert_eq!(move_result.items[0].status, MoveAssetItemStatus::WouldMove);

    let restore_version_params: RestoreVersionParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "expected_version": "018f4c2a-0000-7000-8000-000000000003",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "dry_run": false
    }));
    assert_eq!(
        restore_version_params.version_id,
        "018f4c2a-0000-7000-8000-000000000002"
    );
    let restore_version_result: RestoreVersionResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "dry_run": true,
        "applied": false,
        "changed": true,
        "status": "would_restore",
        "previous_version_id": "018f4c2a-0000-7000-8000-000000000003",
        "current_version_id": "018f4c2a-0000-7000-8000-000000000003",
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
            "frame_map": { "mode": "single", "frames": [] },
            "sequences": [],
            "frame_structure_summary": { "mode": "single", "slot_count": 1, "empty_slot_count": 0 }
        },
        "restored_from_version_id": "018f4c2a-0000-7000-8000-000000000002",
        "warnings": []
    }));
    assert_eq!(
        restore_version_result.status,
        RestoreVersionStatus::WouldRestore
    );

    let create_params: CreateUploadSessionParams = roundtrip(json!({
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "target_placement": { "path": "/incoming" },
        "ttl_seconds": 3600
    }));
    assert_eq!(create_params.ttl_seconds, Some(3600));
    let admin_create: CreateUploadSessionParams = roundtrip(json!({
        "target_placement": { "path": "/incoming" }
    }));
    assert_eq!(admin_create.session_id, None);
    let admin_session_info: CreateUploadSessionResult = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "target_placement": { "path": "/incoming" },
        "status": "open",
        "created_at": "2026-12-17T10:00:00Z",
        "expires_at": "2026-12-17T11:00:00Z",
        "files": []
    }));
    assert_eq!(admin_session_info.session_id, None);
    let session_info: CreateUploadSessionResult = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "target_placement": { "path": "/incoming" },
        "status": "open",
        "created_at": "2026-12-17T10:00:00Z",
        "expires_at": "2026-12-17T11:00:00Z",
        "files": []
    }));
    assert_eq!(session_info.status, UploadSessionStatus::Open);
    let _: UploadSealResult = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "target_placement": { "path": "/incoming" },
        "status": "sealed",
        "created_at": "2026-12-17T10:00:00Z",
        "expires_at": "2026-12-17T11:00:00Z",
        "sealed_at": "2026-12-17T10:05:00Z",
        "files": [{ "path": "upward_burst.png", "size_bytes": 8249, "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }]
    }));
    let _: UploadCancelResult = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "target_placement": { "path": "/incoming" },
        "status": "cancelled",
        "created_at": "2026-12-17T10:00:00Z",
        "expires_at": "2026-12-17T11:00:00Z",
        "files": []
    }));
    let _: ListUploadSessionsParams = roundtrip(json!({
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "status": "sealed"
    }));
    let _: ListUploadSessionsResult = roundtrip(json!({ "sessions": [] }));
    let _: UploadPutParams = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "path": "upward_burst.png",
        "offset": 0,
        "data_base64": "AAAA"
    }));
    let put_result: UploadPutResult = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "path": "upward_burst.png",
        "size_bytes": 16,
        "received_offset": 16
    }));
    assert_eq!(put_result.size_bytes, 16);
    let _: UploadSealParams =
        roundtrip(json!({ "upload_id": "018f4c2a-0000-7000-8000-0000000000ab" }));
    let _: UploadCancelParams =
        roundtrip(json!({ "upload_id": "018f4c2a-0000-7000-8000-0000000000ab" }));

    let _: TrashListParams = roundtrip(json!({ "limit": 50 }));
    let trash: TrashListResult = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "asset_class": "static_image",
            "title": "Draft",
            "trashed_at": "2026-12-17T10:00:00Z",
            "purge_after": "2026-12-24T10:00:00Z",
            "placement": { "path": "/incoming/draft" }
        }],
        "total": 1,
        "has_more": false
    }));
    assert_eq!(trash.items[0].title.as_deref(), Some("Draft"));
    assert_eq!(trash.total, 1);
    let second: TrashListResult = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000003",
            "version_id": "018f4c2a-0000-7000-8000-000000000004",
            "asset_class": "frame_sequence",
            "trashed_at": "2026-12-17T10:00:00Z",
            "purge_after": "2026-12-24T10:00:00Z",
            "placement": { "path": "/" }
        }],
        "total": 2,
        "has_more": true,
        "next_cursor": "opaque"
    }));
    assert_eq!(second.items[0].title, None);
    assert_eq!(second.items[0].asset_class, AssetClass::FrameSequence);

    let retention: RetentionPolicy = roundtrip(json!({ "trash_retention_seconds": 604800 }));
    assert_eq!(retention.trash_retention_seconds, 604800);
    let retention_updated: RetentionPolicy = roundtrip(json!({
        "trash_retention_seconds": 3600,
        "updated_at": "2026-12-17T10:00:00Z"
    }));
    assert!(retention_updated.updated_at.is_some());
    let _: SetRetentionPolicyParams = roundtrip(json!({ "trash_retention_seconds": 0 }));
    let _: PurgeRetentionParams = roundtrip(json!({
        "dry_run": true,
        "items": [{ "asset_id": "018f4c2a-0000-7000-8000-000000000001", "expected_version": "018f4c2a-0000-7000-8000-000000000002" }]
    }));
    let purge: PurgeBatchResult = roundtrip(json!({
        "dry_run": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "ok": true,
            "applied": true,
            "changed": true,
            "status": "purged",
            "lifecycle": { "status": "purged" }
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    assert_eq!(purge.items[0].status, PurgeItemStatus::Purged);

    let preview_options: ImportPreviewOptions = roundtrip(json!({
        "background": "dark",
        "columns": 8
    }));
    assert_eq!(preview_options.columns, Some(8));
    let plan_params: ImportPlanParams = roundtrip(json!({
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "manifest": { "items": [{ "source": "upward_burst.png", "placement": { "path": "/incoming/hero" } }] },
        "preview_options": { "background": "light", "columns": 4 }
    }));
    assert!(plan_params.root_id.is_none());
    assert_eq!(
        plan_params.manifest.items[0]
            .placement
            .as_ref()
            .unwrap()
            .path,
        "/incoming/hero"
    );
    let _: ReplaceContentParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "expected_version": "018f4c2a-0000-7000-8000-000000000002",
        "upload_id": "018f4c2a-0000-7000-8000-0000000000ab",
        "source": "upward_burst.png",
        "reuse_frame_structure": true
    }));
    let _: LifecycleBatchParams = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "placement": { "path": "/restored" }
        }]
    }));
}

#[test]
fn session_capabilities_and_candidate_dtos_roundtrip() {
    let capabilities: SessionCapabilities = roundtrip(json!({
        "is_admin": false,
        "principal": { "kind": "ai", "id": "agent-claude" },
        "effective_tier": "read_only",
        "session": {
            "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
            "principal": { "kind": "ai", "id": "agent-claude" },
            "adapter": "mcp",
            "tier": "read_only",
            "scope": { "library_id": "018f4c2a-0000-7000-8000-0000000000ff" },
            "status": "active",
            "created_at": "2026-12-17T10:00:00Z",
            "expires_at": "9999-12-31T23:59:59Z",
            "never_expires": true,
            "quota": {}
        },
        "library_id": "018f4c2a-0000-7000-8000-0000000000ff",
        "allowed_methods": ["assets.find_similar", "assets.get", "session.capabilities"],
        "job_scope": { "view": "own_or_library_visible", "cancel": "own" },
        "candidate_sets": {
            "max_sets": 16,
            "min_capacity": 1,
            "max_capacity": 200,
            "default_capacity": 200,
            "min_ttl_seconds": 60,
            "max_ttl_seconds": 604800,
            "default_ttl_seconds": 86400
        },
        "supported_asset_classes": ["static_image", "frame_sequence", "document", "bundle", "opaque"],
        "supported_preview_kinds": ["frame", "contact_sheet", "filmstrip", "slot_overlay"],
        "max_request_bytes": 4194304,
        "max_response_bytes": 67108864,
        "max_content_read_bytes": 16777216
    }));
    assert_eq!(capabilities.candidate_sets.max_sets, 16);
    assert_eq!(capabilities.job_scope.cancel, JobCancelScope::Own);

    let set: CandidateSetView = roundtrip(json!({
        "candidate_set_id": "018f4c2a-0000-7000-8000-0000000000dd",
        "name": "round one",
        "owner_kind": "session",
        "owner_session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "owner_principal": { "kind": "ai", "id": "agent-claude" },
        "revision": 2,
        "capacity": 200,
        "count": 1,
        "valid_count": 1,
        "invalid_count": 0,
        "created_at": "2026-12-23T10:00:00Z",
        "updated_at": "2026-12-23T10:01:00Z",
        "expires_at": "2026-12-24T10:00:00Z",
        "items": [{
            "index": 0,
            "item_id": "018f4c2a-0000-7000-8000-0000000000ee",
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "sequence_name": "default",
            "frame_key": "f00",
            "metadata_revision": 3,
            "available": true,
            "state": "valid",
            "current_version_id": "018f4c2a-0000-7000-8000-000000000002",
            "current_metadata_revision": 3
        }]
    }));
    assert_eq!(set.items[0].state, CandidateItemState::Valid);

    let state: CandidateItemState = serde_json::from_value(json!("future_state")).unwrap();
    assert_eq!(state, CandidateItemState::Unknown);
    assert_eq!(state.as_str(), "unknown");
}

#[test]
fn find_similar_and_job_cancel_dtos_roundtrip() {
    let result: FindSimilarResult = roundtrip(json!({
        "reference": {
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "frames": ["f00"],
            "frame_key": "f00",
            "sequence": "default"
        },
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000003",
            "version_id": "018f4c2a-0000-7000-8000-000000000004",
            "asset_class": "frame_sequence",
            "tags": [],
            "facts": {
                "source_width": 64,
                "source_height": 64,
                "frame_structure_mode": "single",
                "slot_count": 1,
                "empty_slot_count": 0,
                "has_alpha_channel": true,
                "transparent_pixel_count": 0,
                "is_fully_opaque": true
            },
            "reasons": [{ "kind": "similar", "field": "visual_similarity", "detail": "similar" }],
            "processing": { "previews": "ready", "search_index": "ready", "derived_paused": false },
            "similar_reference": {
                "reference_asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "reference_version_id": "018f4c2a-0000-7000-8000-000000000002",
                "reference_frame_key": "f00",
                "reference_sequence": "default",
                "similarity": 0.99
            }
        }],
        "index_generation": 4,
        "retrieval": {
            "modes_used": ["visual_vector"],
            "coverage": {
                "total_active": 2,
                "lexical_indexed": 2,
                "semantic_indexed": 0,
                "derived_features_indexed": 2,
                "text_vector_indexed": 0,
                "visual_vector_indexed": 2
            },
            "notes": []
        },
        "has_more": false,
        "truncated": false,
        "truncation_reasons": [],
        "suggestions": []
    }));
    assert_eq!(
        result.items[0]
            .similar_reference
            .as_ref()
            .unwrap()
            .similarity,
        0.99
    );

    let cancel: JobCancelResult = roundtrip(json!({
        "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
        "kind": "export_assets",
        "previous_status": "queued",
        "status": "cancelled",
        "cancel_outcome": "cancelled",
        "cancelled": true,
        "reason": "no longer needed",
        "published_outputs": [],
        "message": "job cancelled"
    }));
    assert_eq!(cancel.cancel_outcome, JobCancelOutcome::Cancelled);
    let history: JobHistoryEntry = roundtrip(json!({
        "seq": 1,
        "at": "2026-12-23T10:00:00Z",
        "kind": "queued",
        "detail": { "total": 1 }
    }));
    assert_eq!(history.kind, "queued");
}

#[test]
fn content_format_profile_units_preview_dtos_roundtrip() {
    let formats = ContentFormatsResult {
        formats: vec![ContentFormatInfo {
            format_id: "csv".to_string(),
            display_name: "CSV table (RFC 4180)".to_string(),
            asset_class: AssetClass::Document,
            subtype: Some("csv".to_string()),
            supported_versions: vec!["rfc4180".to_string()],
            extensions: vec!["csv".to_string()],
            mime_types: vec!["text/csv".to_string()],
            parser: ProcessorRef {
                id: "shiori-csv".to_string(),
                version: "1".to_string(),
            },
            capabilities: ContentFormatCapabilities {
                parse: true,
                preview: true,
                frames: false,
                locations: true,
                export_source: true,
            },
            tools: vec![],
            limitations: vec!["cells are located by sheet, row and column indices".to_string()],
            renderers: vec![],
        }],
        asset_classes: vec![ContentClassInfo {
            class_id: "document".to_string(),
            label: "Document".to_string(),
            supported: true,
            frame_based: false,
            description: "document".to_string(),
            formats: vec!["csv".to_string()],
        }],
    };
    let json = serde_json::to_value(&formats).unwrap();
    let decoded: ContentFormatsResult = serde_json::from_value(json).unwrap();
    assert_eq!(decoded.formats[0].format_id, "csv");
    assert_eq!(decoded.formats[0].asset_class, AssetClass::Document);

    let profile = ContentProfileView {
        format_id: "csv".to_string(),
        format_version: Some("rfc4180".to_string()),
        subtype: Some("csv".to_string()),
        parser_id: "shiori-csv".to_string(),
        parser_version: "1".to_string(),
        parse_state: ContentParseState::Parsed,
        preview_state: ContentPreviewState::Ready,
        statistics: json!({"row_count": 2}),
        warnings: vec![],
        dependencies: vec![],
        tools: vec![],
        created_at: "2026-12-23T10:00:00Z".to_string(),
        updated_at: "2026-12-23T10:00:00Z".to_string(),
    };
    let location = ContentLocation {
        unit_id: "cu_0123456789abcdef01234567".to_string(),
        kind: "table_cell".to_string(),
        locator: json!({"kind": "cell", "sheet": "default", "row": 1, "column": 1, "cell": "B2"}),
        snippet: "alpha".to_string(),
        text_sha256: Some("a".repeat(64)),
        file_role: FileRole::Primary,
        ordinal: 0,
        relative_path: Some("docs/data.csv".to_string()),
        track_id: None,
        start_ms: None,
        end_ms: None,
    };
    let card = SearchCard {
        asset_id: "018f4c2a-0000-7000-8000-000000000001".to_string(),
        version_id: "018f4c2a-0000-7000-8000-000000000002".to_string(),
        asset_class: AssetClass::Document,
        title: None,
        summary: None,
        series: None,
        tags: vec![],
        relations: vec![],
        facts: SearchFacts {
            source_width: 0,
            source_height: 0,
            cell_width: None,
            cell_height: None,
            frame_structure_mode: FrameStructureMode::None,
            slot_count: 0,
            empty_slot_count: 0,
            playback_frame_count: None,
            fps: None,
            frame_durations_ms: None,
            total_duration_ms: None,
            loop_play: None,
            has_alpha_channel: false,
            transparent_pixel_count: 0,
            is_fully_opaque: false,
        },
        matched_sequence: None,
        matched_frame_key: None,
        result_level: None,
        frame_key: None,
        sequence: None,
        frame_index: None,
        frame_label: None,
        time_ms: None,
        reasons: vec![HitReason {
            kind: HitReasonKind::Content,
            field: "content:table_cell".to_string(),
            detail: "cell B2 matches alpha".to_string(),
        }],
        processing: ProcessingStatus {
            previews: ProcessingState::Ready,
            search_index: ProcessingState::Ready,
            derived_paused: false,
        },
        preview_ref: None,
        inline_preview: None,
        similar_reference: None,
        content_locations: Some(vec![location.clone()]),
        timed_match: None,
        timed_matches: vec![],
    };
    let card_json = serde_json::to_value(&card).unwrap();
    assert_eq!(
        card_json["content_locations"][0]["unit_id"],
        json!("cu_0123456789abcdef01234567")
    );
    assert_eq!(card_json["facts"]["frame_structure_mode"], json!("none"));
    let card_decoded: SearchCard = serde_json::from_value(card_json).unwrap();
    assert_eq!(card_decoded.content_locations.unwrap().len(), 1);

    let preview = ContentPreviewResult {
        asset_id: card.asset_id.clone(),
        version_id: card.version_id.clone(),
        format_id: "csv".to_string(),
        subtype: Some("csv".to_string()),
        parse_state: ContentParseState::Parsed,
        preview_state: ContentPreviewState::Ready,
        kind: ContentPreviewKind::Table,
        title: Some("Table".to_string()),
        text: None,
        blocks: vec![],
        sheets: vec![ContentPreviewSheet {
            name: "default".to_string(),
            columns: 2,
            rows: vec![vec!["key".to_string(), "value".to_string()]],
            truncated: false,
        }],
        cues: vec![],
        entries: vec![],
        timed: None,
        model: None,
        truncated: false,
        warnings: vec![],
        capability: ContentCapabilityView {
            supported: true,
            asset_class: AssetClass::Document,
            format_id: "csv".to_string(),
            format_version: None,
            subtype: Some("csv".to_string()),
            parse_state: ContentParseState::Parsed,
            preview_state: ContentPreviewState::Ready,
            supported_versions: vec!["rfc4180".to_string()],
            limitations: vec![],
            tools: vec![],
            preview_via: None,
            message: "format parsed with locatable content".to_string(),
        },
    };
    let preview_json = serde_json::to_value(&preview).unwrap();
    let preview_decoded: ContentPreviewResult = serde_json::from_value(preview_json).unwrap();
    assert_eq!(preview_decoded.kind, ContentPreviewKind::Table);
    let _ = profile;
}

#[test]
fn phase6_3_collaboration_dtos() {
    let _: EventsWatchParams = roundtrip(json!({
        "after_seq": 5,
        "limit": 100,
        "timeout_ms": 5000
    }));
    let watch: EventsWatchResult = roundtrip(json!({
        "events": [],
        "next_seq": 5,
        "latest_seq": 5,
        "oldest_available_seq": 1,
        "has_more": false,
        "gap": false,
        "stream_epoch": 1,
        "timed_out": true
    }));
    assert!(watch.timed_out);
    let _: MetadataMergeParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "base_revision": 1,
        "expected_revision": 2,
        "patch": { "title": "merged" },
        "choices": [{ "field": "title", "decision": "manual", "value": "manual title" }],
        "dry_run": false
    }));
    let merged: MetadataMergeResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "base_revision": 1,
        "expected_revision": 2,
        "dry_run": false,
        "status": "merged",
        "conflicts": [],
        "applied_fields": ["title"],
        "decisions": [{ "field": "title", "decision": "local", "chosen_value": "merged" }],
        "revision": 3,
        "metadata": {
            "revision": 3,
            "fields": { "title": "merged" },
            "history": []
        }
    }));
    assert_eq!(merged.status, MetadataMergeStatus::Merged);
    let _: FrameStructureMergeParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "base_version_id": "018f4c2a-0000-7000-8000-000000000011",
        "expected_version_id": "018f4c2a-0000-7000-8000-000000000012",
        "frame_structure": { "mode": "single" },
        "choices": [{ "field": "fps", "decision": "manual", "value": 30 }],
        "dry_run": true
    }));
    let frame_merge: FrameStructureMergeResult = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "base_version_id": "018f4c2a-0000-7000-8000-000000000011",
        "expected_version_id": "018f4c2a-0000-7000-8000-000000000012",
        "dry_run": false,
        "status": "merged",
        "version_id": "018f4c2a-0000-7000-8000-000000000013",
        "version_number": 3,
        "summary": {
            "mode": "single",
            "slot_count": 1,
            "empty_slot_count": 0
        },
        "diff": {
            "changed": true,
            "mode_changed": false,
            "grid_changed": false,
            "frame_keys_added": [],
            "frame_keys_removed": [],
            "frames_changed": [],
            "frames_reordered": false,
            "sequences_added": [],
            "sequences_removed": [],
            "sequences_changed": []
        },
        "decisions": []
    }));
    assert_eq!(frame_merge.status, FrameStructureMergeStatus::Merged);
    let _: ConflictDecisionListParams = roundtrip(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "kind": "metadata",
        "limit": 50,
        "cursor": "decision-1"
    }));
    let listed: ConflictDecisionListResult = roundtrip(json!({
        "decisions": [{
            "decision_id": "decision-1",
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "kind": "frame_structure",
            "base_ref": "version-1",
            "expected_ref": "version-2",
            "result_ref": "version-3",
            "choices": [{ "field": "fps", "decision": "manual", "value": 30 }],
            "actor": { "principal_kind": "human", "principal_id": "local-admin", "session_id": null, "adapter": "admin" },
            "created_at": "2026-12-24T12:00:00Z",
            "detail": {}
        }],
        "has_more": false
    }));
    assert_eq!(listed.decisions.len(), 1);
}
