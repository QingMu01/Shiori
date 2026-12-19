#![recursion_limit = "512"]

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use shiori_api::*;

fn roundtrip<T>(example: Value) -> T
where
    T: Serialize + DeserializeOwned,
{
    let parsed: T = serde_json::from_value(example.clone()).expect("example must deserialize");
    let serialized = serde_json::to_value(&parsed).expect("value must serialize");
    assert_eq!(serialized, example, "roundtrip must preserve JSON shape");
    parsed
}

#[test]
fn envelope_examples_roundtrip() {
    let request = json!({
        "protocol_version": "1",
        "id": "req-001",
        "method": "assets.update_metadata",
        "params": {
            "dry_run": true,
            "items": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "expected_metadata_revision": 1,
                "patch": { "title": "灰白向上爆发" }
            }]
        },
        "token": "shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "idempotency_key": "label-a-001"
    });
    let parsed: ApiRequest = roundtrip(request);
    assert_eq!(parsed.method, "assets.update_metadata");
    assert_eq!(parsed.idempotency_key.as_deref(), Some("label-a-001"));

    let success = json!({
        "protocol_version": "1",
        "id": "req-002",
        "ok": true,
        "result": { "shutting_down": true }
    });
    let parsed: ApiResponse = roundtrip(success);
    assert_eq!(
        parsed.into_result().unwrap(),
        json!({"shutting_down": true})
    );

    let failure = json!({
        "protocol_version": "1",
        "id": "req-003",
        "ok": false,
        "error": {
            "code": "invalid_request",
            "message": "unknown field `sha256` in metadata patch",
            "retryable": false,
            "details": {
                "field": "sha256",
                "reason": "field_not_writable"
            }
        }
    });
    let parsed: ApiResponse = roundtrip(failure);
    let error = parsed.into_result().unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(!error.retryable);

    let malformed = json!({
        "protocol_version": "1",
        "id": null,
        "ok": false,
        "error": {
            "code": "invalid_request",
            "message": "request is not valid JSON",
            "retryable": false,
            "details": {}
        }
    });
    let parsed: ApiResponse = roundtrip(malformed);
    assert_eq!(parsed.id, None);
}

#[test]
fn error_codes_and_retryability() {
    let cases = [
        (ErrorCode::InvalidRequest, "invalid_request", false),
        (ErrorCode::Unauthenticated, "unauthenticated", false),
        (ErrorCode::CapabilityRequired, "capability_required", false),
        (ErrorCode::OutOfScope, "out_of_scope", false),
        (ErrorCode::NotFound, "not_found", false),
        (ErrorCode::StaleRevision, "stale_revision", false),
        (ErrorCode::StaleVersion, "stale_version", false),
        (ErrorCode::Conflict, "conflict", false),
        (ErrorCode::UnsupportedType, "unsupported_type", false),
        (ErrorCode::RateLimited, "rate_limited", true),
        (ErrorCode::JobFailed, "job_failed", false),
        (ErrorCode::Internal, "internal", false),
    ];
    for (code, text, retryable) in cases {
        let value = serde_json::to_value(code).unwrap();
        assert_eq!(value, json!(text));
        assert_eq!(code.retryable(), retryable);
        let error = ApiError::new(code, "message");
        assert_eq!(error.retryable, retryable);
    }
    let denied = json!({
        "code": "rate_limited",
        "message": "session quota exceeded",
        "retryable": true,
        "details": { "retry_after_ms": 1000 }
    });
    let parsed: ApiError = roundtrip(denied);
    assert_eq!(parsed.code, ErrorCode::RateLimited);
    assert!(parsed.retryable);
}

#[test]
fn request_validation_rejects_unknown_fields() {
    let bad_envelope = json!({
        "protocol_version": "1",
        "id": "req-004",
        "method": "server.info",
        "params": {},
        "token": "x",
        "extra": true
    });
    assert!(serde_json::from_value::<ApiRequest>(bad_envelope).is_err());

    let bad_filter = json!({
        "filters": { "transparency": true }
    });
    assert!(serde_json::from_value::<SearchParams>(bad_filter).is_err());
}

#[test]
fn admin_session_and_server_dtos() {
    let issue_params: IssueSessionParams = roundtrip(json!({
        "principal": { "kind": "ai", "id": "agent-claude", "display_name": "Claude Code" },
        "adapter": "mcp",
        "client_name": "claude-code",
        "tier": "read_only",
        "ttl_seconds": 86400,
        "quota": { "max_requests_per_minute": 120 }
    }));
    assert_eq!(issue_params.adapter, "mcp");

    let issue_result: IssueSessionResult = roundtrip(json!({
        "session": {
            "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
            "principal": { "kind": "ai", "id": "agent-claude", "display_name": "Claude Code" },
            "adapter": "mcp",
            "client_name": "claude-code",
            "tier": "read_only",
            "scope": { "library_id": "018f4c2a-0000-7000-8000-0000000000ff" },
            "status": "active",
            "created_at": "2026-12-17T10:00:00Z",
            "expires_at": "2026-12-18T10:00:00Z",
            "quota": {}
        },
        "token": "shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    }));
    assert_eq!(
        issue_result.session.session_id,
        "018f4c2a-0000-7000-8000-0000000000aa"
    );

    let server_info: ServerInfo = roundtrip(json!({
        "protocol_version": "1",
        "api_version": "1",
        "server_version": "0.1.0",
        "library_id": "018f4c2a-0000-7000-8000-0000000000ff",
        "library_schema_version": 1,
        "started_at": "2026-12-17T10:00:00Z",
        "index_generation": 7,
        "derived_paused": false,
        "supported_asset_classes": ["static_image", "frame_sequence"],
        "supported_preview_kinds": ["frame", "contact_sheet", "filmstrip", "slot_overlay"],
        "max_request_bytes": 4194304,
        "max_response_bytes": 67108864
    }));
    assert_eq!(server_info.index_generation, 7);

    let admin_info: AdminServerInfo = roundtrip(json!({
        "server": {
            "protocol_version": "1",
            "api_version": "1",
            "server_version": "0.1.0",
            "library_id": "018f4c2a-0000-7000-8000-0000000000ff",
            "library_schema_version": 1,
            "started_at": "2026-12-17T10:00:00Z",
            "index_generation": 0,
            "derived_paused": false,
            "supported_asset_classes": ["static_image", "frame_sequence"],
            "supported_preview_kinds": ["frame", "contact_sheet", "filmstrip", "slot_overlay"],
            "max_request_bytes": 4194304,
            "max_response_bytes": 67108864
        },
        "runtime_dir": "/run/user/1000/shiori/018f4c2a-0000-7000-8000-0000000000ff",
        "library_path": "/home/user/Shiori/library"
    }));
    assert_eq!(
        admin_info.runtime_dir,
        "/run/user/1000/shiori/018f4c2a-0000-7000-8000-0000000000ff"
    );

    let session_info: SessionWhoAmIResult = roundtrip(json!({
        "is_admin": false,
        "principal": { "kind": "ai", "id": "agent-claude", "display_name": "Claude Code" },
        "effective_tier": "read_only",
        "session": {
            "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
            "principal": { "kind": "ai", "id": "agent-claude", "display_name": "Claude Code" },
            "adapter": "mcp",
            "tier": "read_only",
            "scope": { "library_id": "018f4c2a-0000-7000-8000-0000000000ff" },
            "status": "active",
            "created_at": "2026-12-17T10:00:00Z",
            "expires_at": "2026-12-18T10:00:00Z",
            "quota": {}
        }
    }));
    assert_eq!(session_info.effective_tier, Some(CapabilityTier::ReadOnly));

    let _: ShutdownResult = roundtrip(json!({ "shutting_down": true }));
    let _: SessionListResult = roundtrip(json!({ "sessions": [] }));
    let _: SessionResult = roundtrip(json!({
        "session": {
            "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
            "principal": { "kind": "ai", "id": "agent-claude" },
            "adapter": "mcp",
            "tier": "metadata_write",
            "scope": { "library_id": "018f4c2a-0000-7000-8000-0000000000ff" },
            "status": "active",
            "created_at": "2026-12-17T10:00:00Z",
            "expires_at": "2026-12-18T10:00:00Z",
            "quota": {}
        }
    }));
    let _: RevokeSessionResult = roundtrip(json!({
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "revoked_at": "2026-12-17T10:05:00Z"
    }));
}

#[test]
fn import_root_maintenance_and_events_dtos() {
    let root: AddImportRootResult = roundtrip(json!({
        "root": {
            "root_id": "018f4c2a-0000-7000-8000-0000000000aa",
            "path": "/home/user/samples",
            "label": "samples",
            "added_at": "2026-12-17T10:00:00Z"
        }
    }));
    assert_eq!(root.root.label.as_deref(), Some("samples"));
    let _: ListImportRootsResult = roundtrip(json!({ "roots": [] }));
    let _: RemoveImportRootResult = roundtrip(json!({
        "root_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "removed": true
    }));
    let _: GcResult = roundtrip(json!({
        "removed_blobs": 1,
        "removed_bytes": 4096,
        "removed_tmp_files": 0,
        "removed_blob_hashes": ["e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"]
    }));
    let _: DerivedMaintenanceResult = roundtrip(json!({ "derived_paused": true }));
    let _: DerivedMaintenanceResult = roundtrip(json!({ "derived_paused": false }));
    let _: IndexMaintenanceResult = roundtrip(json!({ "index_paused": true }));
    let _: IndexMaintenanceResult = roundtrip(json!({ "index_paused": false }));

    let events: EventsReadResult = roundtrip(json!({
        "events": [{
            "seq": 12,
            "event_type": "asset.created",
            "at": "2026-12-17T10:00:00Z",
            "data": {
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002"
            }
        }],
        "next_seq": 12,
        "latest_seq": 12,
        "oldest_available_seq": 1,
        "has_more": false,
        "gap": false
    }));
    assert_eq!(events.events[0].seq, 12);
}

#[test]
fn import_manifest_and_commit_dtos() {
    let manifest: ImportManifest = roundtrip(json!({
        "items": [
            {
                "source": "a/upward_burst.png",
                "metadata": {
                    "title": "向上爆发",
                    "summary": "灰白能量从下向上展开的序列",
                    "description": "向上爆发系列，灰白能量从底部向上展开。",
                    "tags": ["向上爆发", "灰白", "爆发"]
                },
                "frame_structure": {
                    "mode": "grid",
                    "grid": {
                        "columns": 4,
                        "rows": 2,
                        "origin": [0, 0],
                        "cell": [64, 64],
                        "gap": [0, 0],
                        "order": "row_major"
                    },
                    "empty_keys": ["f07"],
                    "sequences": [{
                        "name": "default",
                        "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
                        "fps": 12.0,
                        "loop": false
                    }]
                }
            },
            {
                "source": "b/upward_burst.png",
                "metadata": {
                    "title": "向上爆发",
                    "summary": "灰白能量从下向上展开的序列",
                    "description": "向上爆发系列，灰白能量从底部向上展开。",
                    "tags": ["向上爆发", "灰白", "爆发"]
                },
                "frame_structure": {
                    "mode": "grid",
                    "grid": {
                        "columns": 4,
                        "rows": 2,
                        "origin": [0, 0],
                        "cell": [64, 64],
                        "gap": [0, 0],
                        "order": "row_major"
                    },
                    "empty_keys": ["f07"],
                    "sequences": [{
                        "name": "default",
                        "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"],
                        "fps": 12.0,
                        "loop": false
                    }]
                }
            },
            {
                "source": "c/upward_burst.png",
                "metadata": {
                    "title": "向上爆发",
                    "summary": "灰白能量从下向上展开的序列",
                    "description": "向上爆发系列，灰白能量从底部向上展开。",
                    "tags": ["向上爆发", "灰白", "爆发"]
                },
                "frame_structure": {
                    "mode": "grid",
                    "grid": {
                        "columns": 4,
                        "rows": 2,
                        "origin": [0, 0],
                        "cell": [64, 64],
                        "gap": [0, 0],
                        "order": "row_major"
                    },
                    "empty_keys": ["f07"],
                    "sequences": [{
                        "name": "default",
                        "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
                        "fps": 12.0,
                        "loop": true
                    }]
                }
            },
            {
                "source": "d/upward_burst.png",
                "metadata": {
                    "title": "向上爆发",
                    "summary": "向上爆发静态图",
                    "description": "同名静态图，图案从下向上展开，全部不透明。",
                    "tags": ["向上爆发", "灰白", "爆发"]
                },
                "frame_structure": { "mode": "single" }
            }
        ]
    }));
    assert_eq!(manifest.items.len(), 4);
    assert!(
        !manifest.items[0]
            .frame_structure
            .as_ref()
            .unwrap()
            .sequences
            .as_ref()
            .unwrap()[0]
            .loop_play
    );
    assert!(
        manifest.items[2]
            .frame_structure
            .as_ref()
            .unwrap()
            .sequences
            .as_ref()
            .unwrap()[0]
            .loop_play
    );

    let commit: ImportCommitResult = roundtrip(json!({
        "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
        "draft_id": "018f4c2a-0000-7000-8000-0000000000cc",
        "status": "queued"
    }));
    assert_eq!(commit.status, JobStatus::Queued);
}

#[test]
fn import_plan_and_job_dtos() {
    let plan: ImportPlanResult = roundtrip(json!({
        "draft_id": "018f4c2a-0000-7000-8000-0000000000cc",
        "expires_at": "2026-12-17T11:00:00Z",
        "items": [{
            "index": 0,
            "source": "a/upward_burst.png",
            "ok": true,
            "warnings": [{
                "code": "empty_slot_not_in_sequence",
                "message": "confirmed empty slot f07 is not part of sequence default",
                "details": { "frame_key": "f07", "sequence": "default" }
            }],
            "draft": {
                "asset_class": "frame_sequence",
                "source_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "size_bytes": 1234,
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
                },
                "metadata": {
                    "title": "向上爆发",
                    "summary": "灰白能量从下向上展开的序列",
                    "tags": ["向上爆发", "灰白", "爆发"]
                },
                "draft_previews": [{
                    "preview_id": "dpv_0123456789abcdef0123456789abcdef",
                    "kind": "slot_overlay",
                    "asset_id": "draft:018f4c2a-0000-7000-8000-0000000000cc:0",
                    "version_id": "draft",
                    "background": "checkerboard",
                    "width": 256,
                    "height": 128,
                    "processor": { "id": "shiori-frame-preview", "version": "1" },
                    "frames": [{
                        "index": 0,
                        "label": 1,
                        "frame_key": "f00",
                        "empty": false,
                        "source_rect": { "x": 0, "y": 0, "width": 64, "height": 64 },
                        "preview_rect": { "x": 0, "y": 16, "width": 64, "height": 64 },
                        "fingerprint": "fp_example",
                        "pixel_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    }]
                }]
            }
        }],
        "success_count": 1,
        "failure_count": 0,
        "status": "succeeded"
    }));
    assert_eq!(
        plan.items[0].draft.as_ref().unwrap().frame_map.frames[1]
            .rect
            .y,
        64
    );

    let job: JobView = roundtrip(json!({
        "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
        "kind": "import_commit",
        "status": "partial",
        "created_at": "2026-12-17T10:01:00Z",
        "started_at": "2026-12-17T10:01:01Z",
        "finished_at": "2026-12-17T10:01:02Z",
        "attempts": 1,
        "progress": { "completed": 2, "total": 2 },
        "result": {
            "import_commit": {
                "draft_id": "018f4c2a-0000-7000-8000-0000000000cc",
                "items": [
                    {
                        "index": 0,
                        "source": "a/upward_burst.png",
                        "ok": true,
                        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                        "version_id": "018f4c2a-0000-7000-8000-000000000002"
                    },
                    {
                        "index": 1,
                        "source": "b/upward_burst.png",
                        "ok": false,
                        "error": {
                            "code": "conflict",
                            "message": "source file changed since plan",
                            "retryable": false,
                            "details": { "reason": "source_changed", "source": "b/upward_burst.png" }
                        }
                    }
                ],
                "success_count": 1,
                "failure_count": 1
            }
        },
        "owner": { "kind": "admin" },
        "library_visible": true
    }));
    assert_eq!(job.status, JobStatus::Partial);
    assert!(job.owner.session_id.is_none());
}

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
fn analysis_provider_settings_policy_and_batch_dtos_roundtrip() {
    let params: SetAnalysisProviderParams = roundtrip(json!({
        "provider_id": "stub",
        "kind": "http_json",
        "endpoint": "http://127.0.0.1:9000/v1",
        "model": "vision-model",
        "version": "2026-01",
        "capabilities": ["semantic_analysis", "visual_embedding", "ocr"],
        "cost_cents_per_call": 2,
        "api_key_env": "SHIORI_PROVIDER_KEY",
        "enabled": true
    }));
    assert_eq!(params.capabilities.len(), 3);
    assert_eq!(params.capabilities[2], TaskKind::Ocr);

    let provider: SetAnalysisProviderResult = roundtrip(json!({
        "provider": {
            "provider_id": "stub",
            "kind": "http_json",
            "endpoint": "http://127.0.0.1:9000/v1",
            "model": "vision-model",
            "version": "2026-01",
            "capabilities": ["semantic_analysis", "visual_embedding"],
            "cost_cents_per_call": 2,
            "api_key_env": "SHIORI_PROVIDER_KEY",
            "enabled": true,
            "updated_at": "2026-12-17T10:00:00Z"
        }
    }));
    assert_eq!(provider.provider.model, "vision-model");

    let _: ListAnalysisProvidersResult = roundtrip(json!({
        "providers": [{
            "provider_id": "stub",
            "kind": "http_json",
            "endpoint": "http://127.0.0.1:9000/v1",
            "model": "vision-model",
            "version": "2026-01",
            "capabilities": ["semantic_analysis"],
            "cost_cents_per_call": 2,
            "enabled": false,
            "updated_at": "2026-12-17T10:00:00Z"
        }]
    }));
    let _: RemoveAnalysisProviderParams = roundtrip(json!({ "provider_id": "stub" }));
    let _: RemoveAnalysisProviderResult =
        roundtrip(json!({ "provider_id": "stub", "removed": true }));

    let _: AnalysisSettings = roundtrip(json!({
        "timezone": "+08:00",
        "daily_budget_cents": 10,
        "max_concurrency": 3
    }));
    let _: SetAnalysisSettingsParams = roundtrip(json!({
        "timezone": "UTC",
        "daily_budget_cents": 0,
        "max_concurrency": 1
    }));

    let policy: AnalysisPolicy = roundtrip(json!({
        "task_kind": "visual_embedding",
        "enabled": true,
        "trigger": "scheduled",
        "windows": [{ "start_local": "01:00", "end_local": "03:00" }],
        "provider_id": "stub",
        "outbound_authorized": true
    }));
    assert_eq!(policy.trigger, AnalysisTrigger::Scheduled);
    let _: AnalysisPolicy = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "enabled": true,
        "trigger": "manual",
        "provider_id": null,
        "outbound_authorized": false
    }));
    let ocr_policy: AnalysisPolicy = roundtrip(json!({
        "task_kind": "ocr",
        "enabled": false,
        "trigger": "manual",
        "provider_id": null,
        "outbound_authorized": false
    }));
    assert_eq!(ocr_policy.task_kind, TaskKind::Ocr);
    let _: AnalysisPolicyListResult = roundtrip(json!({ "policies": [] }));
    let _: GetAnalysisPolicyParams = roundtrip(json!({ "task_kind": "ocr" }));

    let _: AnalysisBatchByClassParams = roundtrip(json!({
        "task_kind": "visual_embedding",
        "asset_class": "frame_sequence",
        "retry_failed": false
    }));
    let _: AnalysisBatchParams = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "asset_ids": ["018f4c2a-0000-7000-8000-000000000001"],
        "retry_failed": false
    }));
    let preview: AnalysisBatchPreviewResult = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "eligible_assets": 3,
        "pending_units": 3,
        "reusable_units": 0,
        "restricted_units": 0,
        "estimated_calls": 3,
        "estimated_cost_cents": 6,
        "excluded": []
    }));
    assert_eq!(preview.estimated_calls, 3);
    let _: AnalysisBatchPreviewResult = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "eligible_assets": 3,
        "pending_units": 0,
        "reusable_units": 0,
        "restricted_units": 3,
        "estimated_calls": 0,
        "estimated_cost_cents": 0,
        "wait_reason": "outbound_not_authorized",
        "excluded": [{ "asset_id": "00000000-0000-0000-0000-000000000000", "reason": "not_found" }]
    }));
    let submit: AnalysisBatchSubmitResult = roundtrip(json!({
        "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
        "task_kind": "semantic_analysis",
        "status": "queued",
        "unit_count": 3,
        "reused_count": 0,
        "estimated_cost_cents": 6
    }));
    assert_eq!(submit.status, JobStatus::Queued);

    let job_result_encoded =
        serde_json::to_value(JobResult::AnalysisBatch(AnalysisBatchJobResult {
            task_kind: TaskKind::VisualEmbedding,
            counts: AnalysisBatchCounts {
                total: 2,
                succeeded: 1,
                failed: 1,
                waiting: 0,
                reused: 0,
            },
            items: vec![AnalysisBatchUnitOutcome {
                asset_id: "018f4c2a-0000-7000-8000-000000000001".to_string(),
                version_id: "018f4c2a-0000-7000-8000-000000000002".to_string(),
                frame_key: Some("f00".to_string()),
                unit_id: Some(5),
                status: "succeeded".to_string(),
                wait_reason: None,
                error: None,
                provider_id: Some("stub".to_string()),
                model: Some("vision-model".to_string()),
            }],
            items_truncated: false,
        }))
        .unwrap();
    let _: JobResult = roundtrip(job_result_encoded);
    let job_result_error: JobResult = roundtrip(json!({
        "analysis_batch": {
            "task_kind": "visual_embedding",
            "counts": { "total": 1, "succeeded": 0, "failed": 1, "waiting": 0, "reused": 0 },
            "items": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "status": "failed",
                "error": { "reason": "provider_http_status", "message": "provider returned a non-2xx status", "http_status": 500 }
            }],
            "items_truncated": false
        }
    }));
    assert!(matches!(job_result_error, JobResult::AnalysisBatch(_)));

    let _: AnalysisCoverageParams = roundtrip(json!({ "asset_ids": [] }));
    let coverage: AnalysisCoverageResult = roundtrip(json!({
        "total_active": 4,
        "authoritative_descriptions": { "covered": 1, "total": 4 },
        "machine_suggestions": { "assets_with_suggestions": 2, "total": 4 },
        "tasks": [{
            "task_kind": "visual_embedding",
            "covered_assets": 1,
            "partial_assets": 1,
            "waiting_assets": 1,
            "failed_assets": 0,
            "pending_assets": 1,
            "waiting": { "waiting_budget": 3 },
            "pending_units": 3,
            "waiting_budget": 3,
            "units_total": 7,
            "units_queued": 3,
            "units_running": 0,
            "units_succeeded": 4,
            "units_failed": 0,
            "units_unknown": 0,
            "units_skipped": 0
        }],
        "visual_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 4,
            "applicable_frames": 7
        }],
        "ocr_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 2,
            "applicable_frames": 7
        }],
        "semantic_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 80,
            "applicable_frames": 128,
            "processed_segments": 2,
            "applicable_segments": 3,
            "frames_seen": ["f00", "f07"],
            "coverage_intervals": [{
                "start_index": 0,
                "end_index": 0,
                "start_frame_key": "f00",
                "end_frame_key": "f00",
                "frame_count": 1
            }]
        }]
    }));
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.ocr_partial_sequences.len(), 1);
    assert_eq!(coverage.semantic_partial_sequences.len(), 1);
    assert_eq!(
        coverage.semantic_partial_sequences[0].coverage_intervals[0].frame_count,
        1
    );
    let retrieval_coverage: RetrievalCoverage = roundtrip(json!({
        "total_active": 4,
        "lexical_indexed": 4,
        "semantic_indexed": 1,
        "semantic_partial": 1,
        "derived_features_indexed": 4,
        "text_vector_indexed": 0,
        "visual_vector_indexed": 0
    }));
    assert_eq!(retrieval_coverage.semantic_partial, 1);

    let _: AnalysisUsageParams = roundtrip(json!({ "day": "2026-12-17" }));
    let usage: AnalysisUsageResult = roundtrip(json!({
        "day": "2026-12-17",
        "timezone": "UTC",
        "daily_budget_cents": 10,
        "spent_cents": 4,
        "reserved_cents": 2,
        "remaining_cents": 4,
        "entries": [{
            "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
            "task_kind": "visual_embedding",
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "frame_key": "f00",
            "provider_id": "stub",
            "model": "vision-model",
            "model_version": "2026-01",
            "cost_cents": 2,
            "status": "succeeded",
            "created_at": "2026-12-17T10:00:00Z",
            "settled_at": "2026-12-17T10:00:01Z"
        }]
    }));
    assert_eq!(usage.entries.len(), 1);
}

#[test]
fn unknown_enum_values_decode_forward_compatibly() {
    assert_eq!(
        serde_json::to_value(HitReasonKind::TextVector).unwrap(),
        json!("text_vector")
    );
    assert_eq!(HitReasonKind::TextVector.as_str(), "text_vector");
    let reason: HitReason = serde_json::from_value(json!({
        "kind": "future_reason",
        "field": "future.field",
        "detail": "from a newer server"
    }))
    .expect("unknown hit reason must decode");
    assert_eq!(reason.kind, HitReasonKind::Unknown);
    assert_eq!(reason.kind.as_str(), "unknown");
    assert_eq!(serde_json::to_value(reason.kind).unwrap(), json!("unknown"));

    let card: SearchCard = serde_json::from_value(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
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
        "reasons": [{
            "kind": "future_reason",
            "field": "future.field",
            "detail": "from a newer server"
        }],
        "processing": {
            "previews": "ready",
            "search_index": "ready",
            "derived_paused": false
        }
    }))
    .expect("search card with unknown reason kind must decode");
    assert_eq!(card.reasons[0].kind, HitReasonKind::Unknown);

    let mode: RetrievalMode =
        serde_json::from_value(json!("future_mode")).expect("unknown retrieval mode");
    assert_eq!(mode, RetrievalMode::Unknown);
    assert_eq!(mode.as_str(), "unknown");

    for (kind, text) in [
        (TaskKind::SemanticAnalysis, "semantic_analysis"),
        (TaskKind::TextEmbedding, "text_embedding"),
        (TaskKind::VisualEmbedding, "visual_embedding"),
        (TaskKind::Ocr, "ocr"),
        (TaskKind::QueryEmbedding, "query_embedding"),
        (TaskKind::MultimodalRerank, "multimodal_rerank"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(text));
        assert_eq!(kind.as_str(), text);
    }
    let unknown_task: TaskKind =
        serde_json::from_value(json!("future_task")).expect("unknown usage task kind");
    assert_eq!(unknown_task, TaskKind::Unknown);
    assert_eq!(unknown_task.as_str(), "unknown");
    assert_eq!(
        serde_json::to_value(unknown_task).unwrap(),
        json!("unknown")
    );

    let usage: AnalysisUsageResult = serde_json::from_value(json!({
        "day": "2026-12-18",
        "timezone": "UTC",
        "daily_budget_cents": 10,
        "spent_cents": 2,
        "reserved_cents": 0,
        "remaining_cents": 8,
        "entries": [{
            "task_kind": "future_task",
            "provider_id": "stub",
            "model": "model",
            "model_version": "1",
            "cost_cents": 2,
            "status": "succeeded",
            "created_at": "2026-12-18T00:00:00Z"
        }]
    }))
    .expect("usage result with unknown task kind must decode");
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].task_kind, TaskKind::Unknown);

    // Known JSON contract shapes are unchanged.
    let known: HitReason = serde_json::from_value(json!({
        "kind": "rerank",
        "field": "score",
        "detail": "fused=0.01"
    }))
    .unwrap();
    assert_eq!(known.kind, HitReasonKind::Rerank);
    assert_eq!(
        serde_json::to_value(known).unwrap(),
        json!({ "kind": "rerank", "field": "score", "detail": "fused=0.01" })
    );
}
