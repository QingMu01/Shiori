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
    let open_params: OpenSessionParams = roundtrip(json!({
        "principal": { "kind": "human", "id": "local-user" },
        "adapter": "cli",
        "client_name": "auto-session"
    }));
    assert_eq!(open_params.adapter, "cli");
    let unlimited: IssueSessionResult = roundtrip(json!({
        "session": {
            "session_id": "018f4c2a-0000-7000-8000-0000000000bb",
            "principal": { "kind": "ai", "id": "mcp-client" },
            "adapter": "mcp",
            "tier": "read_only",
            "scope": { "library_id": "018f4c2a-0000-7000-8000-0000000000ff" },
            "status": "active",
            "created_at": "2026-12-21T10:00:00Z",
            "expires_at": "9999-12-31T23:59:59Z",
            "never_expires": true,
            "quota": {}
        },
        "token": "shiori_018f4c2a-0000-7000-8000-0000000000bb_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    }));
    assert!(unlimited.session.never_expires);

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
        "library_schema_version": 22,
        "started_at": "2026-12-17T10:00:00Z",
        "index_generation": 7,
        "derived_paused": false,
        "supported_asset_classes": ["static_image", "frame_sequence", "document", "bundle", "opaque"],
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
            "library_schema_version": 22,
            "started_at": "2026-12-17T10:00:00Z",
            "index_generation": 0,
            "derived_paused": false,
            "supported_asset_classes": ["static_image", "frame_sequence", "document", "bundle", "opaque"],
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
        "gap": false,
        "stream_epoch": 0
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
                "placement": { "path": "/" },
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
        "library_visible": true,
        "history": []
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
        "authoritative_tags": { "covered": 3, "total": 4 },
        "machine_suggestions": { "assets_with_suggestions": 2, "total": 4 },
        "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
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
    assert_eq!(coverage.authoritative_tags.covered, 3);
    assert_eq!(
        coverage.collection_id.as_deref(),
        Some("018f4c2a-0000-7000-8000-0000000000c1")
    );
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
        "external_calls": 1,
        "external_spent_cents": 2,
        "local_calls": 1,
        "local_spent_cents": 2,
        "providers": [{
            "provider_id": "stub",
            "model": "vision-model",
            "model_version": "2026-01",
            "external_calls": 1,
            "local_calls": 1,
            "external_spent_cents": 2,
            "local_spent_cents": 2,
            "reserved_cents": 2
        }],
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
            "settled_at": "2026-12-17T10:00:01Z",
            "external": true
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
    assert_eq!(
        serde_json::to_value(HitReasonKind::Similar).unwrap(),
        json!("similar")
    );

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

// ---------------------------------------------------------------------------
// v0.18 metadata write tools. `R22`..`R49` are the contract's JSON examples
// copied verbatim; `contract_result` checks the whole envelope and that the
// typed result re-encodes to the documented JSON.
// ---------------------------------------------------------------------------

fn contract_result<T>(example: &str) -> T
where
    T: Serialize + DeserializeOwned,
{
    let envelope: Value = serde_json::from_str(example).expect("example must be JSON");
    let response: ApiResponse = roundtrip(envelope);
    let result = response.into_result().expect("example must be a success");
    let parsed: T =
        serde_json::from_value(result.clone()).expect("example result must deserialize");
    assert_eq!(
        serde_json::to_value(&parsed).expect("typed result must serialize"),
        result,
        "typed result must re-encode to the documented JSON"
    );
    parsed
}

fn contract_error(example: &str) -> ApiError {
    let envelope: Value = serde_json::from_str(example).expect("example must be JSON");
    let response: ApiResponse = roundtrip(envelope);
    response
        .into_result()
        .expect_err("example must be a failure")
}

const R22: &str = r#"{"protocol_version":"1","id":"r22","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"asset":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","asset_class":"frame_sequence","lifecycle":{"status":"active"},"placement":{"path":"/"},"current_version_id":"018f4c2a-0000-7000-8000-000000000002","selected_version_id":"018f4c2a-0000-7000-8000-000000000002","metadata_revision":1,"metadata":{"revision":1,"fields":{"title":"向上爆发","summary":"灰白能量从下向上展开的序列","description":"向上爆发系列，灰白能量从底部向上展开。","tags":["向上爆发","灰白","爆发"]},"field_sources":{"title":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"summary":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"description":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"tags":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"}},"history":[{"revision":1,"at":"2026-12-17T10:00:00Z","source":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"changes":[{"field":"title","before":null,"after":"向上爆发"},{"field":"tags","before":null,"after":["向上爆发","灰白","爆发"]}]}]},"version":{"version_id":"018f4c2a-0000-7000-8000-000000000002","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_number":1,"origin":"import","created_at":"2026-12-17T10:00:00Z","created_by":{"kind":"human","principal_id":"local-admin"},"file_refs":[{"role":"primary","name":"upward_burst.png","mime":"image/png","blob_sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","size_bytes":5347}],"technical_facts":{"mime":"image/png","size_bytes":5347,"sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","source_width":256,"source_height":128,"has_alpha_channel":true,"total_pixel_count":32768,"transparent_pixel_count":30402,"is_fully_opaque":false},"frame_map":{"mode":"grid","grid":{"columns":4,"rows":2,"origin":[0,0],"cell":[64,64],"gap":[0,0],"order":"row_major"},"frames":[{"key":"f00","index":0,"source_file":"primary","rect":{"x":0,"y":0,"width":64,"height":64},"empty":false},{"key":"f04","index":4,"source_file":"primary","rect":{"x":0,"y":64,"width":64,"height":64},"empty":false},{"key":"f07","index":7,"source_file":"primary","rect":{"x":192,"y":64,"width":64,"height":64},"empty":true}]},"sequences":[{"name":"default","frames":["f00","f01","f02","f03","f04","f05","f06"],"fps":12.0,"loop":false}],"default_sequence":"default","frame_structure_summary":{"mode":"grid","slot_count":8,"empty_slot_count":1,"cell_width":64,"cell_height":64,"playback_frame_count":7,"fps":12.0,"loop":false,"default_sequence":"default"}},"created_at":"2026-12-17T10:00:00Z","updated_at":"2026-12-17T10:00:00Z"}}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;
const R23: &str = r#"{"protocol_version":"1","id":"r23","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000099","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}],"success_count":0,"failure_count":1,"status":"failed"}}"#;
const R24: &str = r#"{"protocol_version":"1","id":"r24","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["title"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;
const R24B: &str = r#"{"protocol_version":"1","id":"r24b","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["description"],"skipped_fields":["summary"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;
const R25: &str = r#"{"protocol_version":"1","id":"r25","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":3,"metadata":{"revision":3,"fields":{"title":"人工标题"}}}}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}"#;
const R25B: &str = r#"{"protocol_version":"1","id":"r25b","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"conflict","message":"field value written by a human cannot be overwritten by an AI session","retryable":false,"details":{"reason":"human_value_protected","fields":["description"]}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}"#;
const R25C: &str = r#"{"protocol_version":"1","id":"r25c","ok":false,"error":{"code":"conflict","message":"atomic batch aborted","retryable":false,"details":{"reason":"atomic_batch_aborted","failures":[{"item_index":1,"asset_id":"018f4c2a-0000-7000-8000-000000000002","error":{"code":"out_of_scope","message":"field is restricted by policy","retryable":false,"details":{"field":"notes","reason":"field_restricted","allowed_kinds":["human"]}}},{"item_index":2,"asset_id":"018f4c2a-0000-7000-8000-000000000003","error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":4,"metadata":{"revision":4,"fields":{}}}}}}]}}}"#;
const R41B: &str = r#"{"protocol_version":"1","id":"r41b","ok":true,"result":{"jobs":[{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","kind":"import_commit","status":"partial","created_at":"2026-12-17T10:01:00Z","started_at":"2026-12-17T10:01:01Z","finished_at":"2026-12-17T10:01:02Z","attempts":1,"progress":{"completed":2,"total":2},"owner":{"kind":"admin"},"library_visible":true}],"has_more":false}}"#;
const R42: &str = r#"{"protocol_version":"1","id":"r42","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"updated","changed_fields":["tags"],"metadata_revision":4}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;
const R43: &str = r#"{"protocol_version":"1","id":"r43","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"reviewed","fields":["description","tags"],"metadata_revision":3}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;
const R44: &str = r#"{"protocol_version":"1","id":"r44","ok":true,"result":{"field":"notes","mode":"restricted","allowed_kinds":["human"],"updated_at":"2026-12-19T10:00:00Z"}}"#;
const R45: &str = r#"{"protocol_version":"1","id":"r45","ok":true,"result":{"dry_run":false,"atomic":false,"status":"succeeded","success_count":2,"failure_count":0,"operations":[{"index":0,"op":"create","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":1,"status":"applied"},{"index":1,"op":"add_members","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":2,"status":"applied","added":["018f4c2a-0000-7000-8000-000000000001","018f4c2a-0000-7000-8000-000000000002"]}]}}"#;
const R46: &str = r#"{"protocol_version":"1","id":"r46","ok":true,"result":{"dry_run":false,"atomic":false,"status":"failed","success_count":0,"failure_count":1,"operations":[{"index":0,"op":"create","ok":false,"status":"failed","error":{"code":"conflict","message":"collection name already exists","retryable":false,"details":{"reason":"collection_name_exists","current":{"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":1,"name":"特效"}}}}]}}"#;
const R47: &str = r#"{"protocol_version":"1","id":"r47","ok":true,"result":{"enabled":true,"min_confidence":0.8,"updated_at":"2026-12-19T10:00:00Z"}}"#;
const R48: &str = r#"{"protocol_version":"1","id":"r48","ok":true,"result":{"term":{"canonical":"受击反馈","aliases":["hit feedback","impact feedback"]}}}"#;
const R49: &str = r#"{"protocol_version":"1","id":"r49","ok":true,"result":{"events":[{"seq":12,"at":"2026-12-17T10:05:00Z","principal":{"kind":"ai","id":"agent-claude"},"session_id":"018f4c2a-0000-7000-8000-0000000000aa","adapter":"mcp","request_id":"req-7","command":"assets.update_metadata","resource":"asset:018f4c2a-0000-7000-8000-000000000001","result":"ok","detail":{"previous_metadata_revision":1,"metadata_revision":2,"changed_fields":["description"]}}],"next_seq":12,"has_more":false}}"#;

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

#[test]
fn contract_update_metadata_examples() {
    let preview: UpdateMetadataResult = contract_result(R24);
    assert!(!preview.atomic);
    assert_eq!(
        preview.items[0].status,
        UpdateMetadataItemStatus::WouldUpdate
    );
    assert!(preview.items[0].skipped_fields.is_empty());

    let fill_missing: UpdateMetadataResult = contract_result(R24B);
    assert_eq!(
        fill_missing.items[0].skipped_fields,
        vec!["summary".to_string()]
    );
    assert_eq!(
        fill_missing.items[0].changed_fields,
        vec!["description".to_string()]
    );

    let stale: UpdateMetadataResult = contract_result(R25);
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );

    let protected: UpdateMetadataResult = contract_result(R25B);
    assert_eq!(
        protected.items[0].error.as_ref().unwrap().details["fields"],
        json!(["description"])
    );

    let aborted = contract_error(R25C);
    assert_eq!(aborted.code, ErrorCode::Conflict);
    assert_eq!(aborted.details["reason"], json!("atomic_batch_aborted"));
    let failures = aborted.details["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0]["item_index"], json!(1));

    let params: UpdateMetadataParams = roundtrip(json!({
        "dry_run": true,
        "atomic": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 1,
            "mode": "fill_missing",
            "patch": {
                "title": "灰白向上爆发",
                "tags_add": ["向上爆发"],
                "tags_remove": ["能量"],
                "relations_add": [{ "kind": "variant_of", "asset_id": "018f4c2a-0000-7000-8000-000000000002" }],
                "relations_remove": [{ "kind": "references", "asset_id": "018f4c2a-0000-7000-8000-000000000003" }]
            }
        }]
    }));
    assert_eq!(params.atomic, Some(true));
    assert_eq!(params.items[0].mode, Some(MetadataUpdateMode::FillMissing));
    assert!(params.items[0].patch.unknown.is_empty());
    let relation = &params.items[0].patch.relations_add.as_ref().unwrap()[0];
    assert_eq!(relation.kind, RelationKind::VariantOf);
    assert_eq!(
        serde_json::to_value(MetadataUpdateMode::Merge).unwrap(),
        json!("merge")
    );
    assert_eq!(MetadataUpdateMode::default(), MetadataUpdateMode::Merge);

    // `collections` is not a patch field, so it stays in `unknown` for Core
    // to reject as read-only.
    let read_only: MetadataPatch = roundtrip(json!({
        "collections": ["018f4c2a-0000-7000-8000-0000000000c1"]
    }));
    assert_eq!(read_only.unknown.len(), 1);
    assert!(read_only.relations_add.is_none());
}

#[test]
fn contract_revert_and_review_examples() {
    let reverted: UpdateMetadataResult = contract_result(R42);
    assert!(!reverted.atomic);
    assert_eq!(reverted.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(reverted.items[0].changed_fields, vec!["tags".to_string()]);

    let params: RevertMetadataParams = roundtrip(json!({
        "dry_run": true,
        "atomic": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 4,
            "to_revision": 2,
            "fields": ["tags", "relations"]
        }]
    }));
    assert_eq!(params.items[0].to_revision, 2);
    assert_eq!(params.items[0].fields.as_ref().unwrap().len(), 2);
    let everything: RevertMetadataParams = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 4,
            "to_revision": 1
        }]
    }));
    assert_eq!(everything.items[0].fields, None);

    let reviewed: ReviewMetadataResult = contract_result(R43);
    assert!(!reviewed.atomic);
    assert_eq!(reviewed.items[0].status, ReviewItemStatus::Reviewed);
    assert!(reviewed.items[0].applied);
    assert_eq!(
        reviewed.items[0].fields,
        vec!["description".to_string(), "tags".to_string()]
    );
    assert_eq!(reviewed.items[0].metadata_revision, Some(3));
    let review_params: ReviewMetadataParams = roundtrip(json!({
        "dry_run": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 3,
            "fields": ["description", "tags"]
        }]
    }));
    assert_eq!(review_params.items[0].fields.len(), 2);
    assert_eq!(review_params.atomic, None);
}

#[test]
fn contract_collections_examples() {
    let list_params: CollectionsListParams = roundtrip(json!({
        "collection_ids": ["018f4c2a-0000-7000-8000-0000000000c1"]
    }));
    assert_eq!(list_params.collection_ids.as_ref().unwrap().len(), 1);
    let _: CollectionsListResult = roundtrip(json!({
        "collections": [{
            "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
            "name": "受击反馈",
            "description": "受击与爆发特效",
            "revision": 2,
            "member_count": 2,
            "created_at": "2026-12-19T10:00:00Z",
            "updated_at": "2026-12-19T10:00:05Z"
        }]
    }));

    let updated: CollectionsUpdateResult = contract_result(R45);
    assert_eq!(updated.operations.len(), 2);
    assert_eq!(
        updated.operations[1].op,
        CollectionOperationKind::AddMembers
    );
    assert_eq!(updated.operations[1].revision, Some(2));
    assert_eq!(updated.operations[1].added.len(), 2);
    assert!(updated.operations[0].error.is_none());

    let conflict: CollectionsUpdateResult = contract_result(R46);
    let failed = &conflict.operations[0];
    assert!(!failed.ok);
    assert_eq!(failed.status, CollectionOperationStatus::Failed);
    assert_eq!(failed.error.as_ref().unwrap().code, ErrorCode::Conflict);

    let params: CollectionsUpdateParams = roundtrip(json!({
        "dry_run": true,
        "atomic": false,
        "operations": [
            { "op": "create", "name": "受击反馈", "description": "受击与爆发特效" },
            { "op": "rename", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "expected_revision": 1, "name": "受击" },
            { "op": "delete", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "expected_revision": 2 },
            { "op": "add_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": ["018f4c2a-0000-7000-8000-000000000001", "018f4c2a-0000-7000-8000-000000000002"] },
            { "op": "remove_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": ["018f4c2a-0000-7000-8000-000000000002"] }
        ]
    }));
    for (kind, text) in [
        (CollectionOperationKind::Create, "create"),
        (CollectionOperationKind::Rename, "rename"),
        (CollectionOperationKind::Delete, "delete"),
        (CollectionOperationKind::AddMembers, "add_members"),
        (CollectionOperationKind::RemoveMembers, "remove_members"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(text));
    }
    let kinds: Vec<CollectionOperationKind> = params
        .operations
        .iter()
        .map(|operation| operation.kind())
        .collect();
    assert_eq!(
        kinds,
        vec![
            CollectionOperationKind::Create,
            CollectionOperationKind::Rename,
            CollectionOperationKind::Delete,
            CollectionOperationKind::AddMembers,
            CollectionOperationKind::RemoveMembers,
        ]
    );
    assert!(matches!(
        &params.operations[1],
        CollectionOperation::Rename { name, description: None, .. } if name.as_deref() == Some("受击")
    ));
    assert!(matches!(
        &params.operations[4],
        CollectionOperation::RemoveMembers { asset_ids, .. } if asset_ids.len() == 1
    ));

    // Each op accepts only its own keys, and the op tag is a closed set.
    for invalid in [
        json!({ "op": "create", "name": "x", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "op": "delete", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": [] }),
        json!({ "op": "add_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "op": "merge", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "name": "no op tag" }),
    ] {
        assert!(
            serde_json::from_value::<CollectionOperation>(invalid.clone()).is_err(),
            "{invalid} must be rejected"
        );
    }

    let partial: CollectionsUpdateResult = roundtrip(json!({
        "dry_run": false,
        "atomic": false,
        "status": "partial",
        "success_count": 1,
        "failure_count": 0,
        "operations": [{
            "index": 0,
            "op": "add_members",
            "ok": true,
            "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
            "revision": 3,
            "status": "partial",
            "added": ["018f4c2a-0000-7000-8000-000000000001"],
            "unchanged": ["018f4c2a-0000-7000-8000-000000000002"],
            "failed": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000099",
                "error": { "code": "not_found", "message": "resource not found", "retryable": false, "details": {} }
            }]
        }]
    }));
    let operation = &partial.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Partial);
    assert_eq!(operation.failed[0].error.code, ErrorCode::NotFound);
}

#[test]
fn contract_field_policy_examples() {
    let notes: FieldPolicy = contract_result(R44);
    assert_eq!(notes.mode, FieldPolicyMode::Restricted);
    assert_eq!(notes.allowed_kinds, vec![FieldSourceKind::Human]);
    let _: FieldPolicyListResult = roundtrip(json!({
        "policies": [
            { "field": "title", "mode": "open", "allowed_kinds": [], "updated_at": "2026-12-19T10:00:00Z" }
        ]
    }));
    let _: GetFieldPolicyParams = roundtrip(json!({ "field": "notes" }));
    let restricted: FieldPolicySetParams = roundtrip(json!({
        "field": "notes",
        "mode": "restricted",
        "allowed_kinds": ["ai", "human"]
    }));
    assert_eq!(restricted.allowed_kinds.as_ref().unwrap().len(), 2);
    let open: FieldPolicySetParams = roundtrip(json!({ "field": "title", "mode": "open" }));
    assert_eq!(open.allowed_kinds, None);
}

#[test]
fn contract_tag_promotion_examples() {
    let policy: TagPromotionPolicy = contract_result(R47);
    assert!(policy.enabled);
    assert_eq!(policy.min_confidence, 0.8);
    let set: TagPromotionSetParams = roundtrip(json!({ "enabled": false }));
    assert_eq!(set.min_confidence, None);
    let list_params: TagPromotionListParams = roundtrip(json!({ "batch_key": "auto" }));
    assert_eq!(list_params.asset_id, None);

    let promotions: TagPromotionListResult = roundtrip(json!({
        "promotions": [
            {
                "promotion_id": 1,
                "batch_key": "auto",
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "from_revision": 1,
                "to_revision": 2,
                "tags": ["受击反馈"],
                "provider_id": "stub",
                "model": "vision-model",
                "model_version": "2026-01",
                "created_at": "2026-12-19T10:00:00Z",
                "reverted_at": "2026-12-19T11:00:00Z"
            },
            {
                "promotion_id": 2,
                "batch_key": "018f4c2a-0000-7000-8000-0000000000bb",
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "from_revision": 3,
                "to_revision": 4,
                "tags": ["起手"],
                "provider_id": "stub",
                "model": "vision-model",
                "model_version": "2026-01",
                "created_at": "2026-12-19T12:00:00Z"
            }
        ]
    }));
    assert!(promotions.promotions[1].reverted_at.is_none());

    let _: TagPromotionRevertParams = roundtrip(json!({ "batch_key": "auto", "dry_run": true }));
    let reverted: TagPromotionRevertResult = roundtrip(json!({
        "batch_key": "auto",
        "dry_run": false,
        "items": [
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "ok": true,
                "applied": true,
                "status": "reverted",
                "removed_tags": ["受击反馈"],
                "metadata_revision": 5
            },
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000002",
                "ok": true,
                "applied": false,
                "status": "unchanged",
                "removed_tags": []
            },
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000003",
                "ok": false,
                "error": { "code": "not_found", "message": "resource not found", "retryable": false, "details": {} },
                "applied": false,
                "status": "failed",
                "removed_tags": []
            }
        ],
        "success_count": 2,
        "failure_count": 1,
        "status": "partial"
    }));
    assert_eq!(
        reverted.items[0].status,
        TagPromotionRevertItemStatus::Reverted
    );
    assert_eq!(
        reverted.items[2].status,
        TagPromotionRevertItemStatus::Failed
    );
    assert_eq!(
        serde_json::to_value(TagPromotionRevertItemStatus::WouldRevert).unwrap(),
        json!("would_revert")
    );
}

#[test]
fn contract_controlled_terms_examples() {
    let set: ControlledTermSetResult = contract_result(R48);
    assert_eq!(set.term.canonical, "受击反馈");
    assert_eq!(
        set.term.aliases,
        vec!["hit feedback".to_string(), "impact feedback".to_string()]
    );
    let _: ControlledTermsListResult = roundtrip(json!({
        "terms": [
            { "canonical": "受击反馈", "aliases": [] },
            { "canonical": "向上爆发", "aliases": ["upward burst"] }
        ]
    }));
    let params: ControlledTermSetParams = roundtrip(json!({
        "canonical": "受击反馈",
        "aliases": ["hit feedback"]
    }));
    assert_eq!(params.aliases.len(), 1);
}

#[test]
fn contract_audit_read_examples() {
    let audit: AuditReadResult = contract_result(R49);
    let event = &audit.events[0];
    assert_eq!(event.principal.as_ref().unwrap().kind, ActorKind::Ai);
    assert_eq!(event.result, AuditOutcome::Ok);
    assert_eq!(event.detail["metadata_revision"], json!(2));

    let params: AuditReadParams = roundtrip(json!({
        "after_seq": 12,
        "limit": 500,
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "command": "assets.update_metadata",
        "result": "error"
    }));
    assert_eq!(params.result, Some(AuditOutcome::Error));
    assert_eq!(DEFAULT_AUDIT_READ_LIMIT, 100);
    assert_eq!(MAX_AUDIT_READ_LIMIT, 500);

    let failed: AuditReadResult = serde_json::from_value(json!({
        "events": [{
            "seq": 13,
            "at": "2026-12-17T10:05:01Z",
            "principal": { "kind": "system", "id": "system" },
            "command": "metadata.tag_promotion",
            "resource": "asset:018f4c2a-0000-7000-8000-000000000001",
            "result": "future_outcome",
            "error_code": "conflict",
            "detail": { "reason": "atomic_batch_aborted" }
        }],
        "next_seq": 12,
        "has_more": false
    }))
    .expect("unknown audit outcome must decode");
    assert_eq!(failed.events[0].result, AuditOutcome::Unknown);
    assert_eq!(failed.events[0].result.as_str(), "unknown");
    assert_eq!(failed.events[0].error_code, Some(ErrorCode::Conflict));
    assert_eq!(
        failed.events[0].principal.as_ref().unwrap().kind,
        ActorKind::System
    );
}

#[test]
fn contract_jobs_list_examples() {
    let jobs: JobsListResult = contract_result(R41B);
    assert_eq!(jobs.jobs.len(), 1);
    assert!(!jobs.has_more);
    assert!(jobs.next_cursor.is_none());
    assert_eq!(jobs.jobs[0].kind, JobKind::ImportCommit);
    let summary = serde_json::to_value(&jobs.jobs[0]).unwrap();
    assert!(summary.get("result").is_none());
    assert!(summary.get("error").is_none());

    let params: JobsListParams = roundtrip(json!({
        "status": "running",
        "kind": "analysis_batch",
        "limit": 200,
        "cursor": "opaque"
    }));
    assert_eq!(params.status, Some(JobStatus::Running));
    let default: JobsListParams = serde_json::from_value(json!({})).expect("all filters optional");
    assert_eq!(default.kind, None);
    assert_eq!(DEFAULT_JOBS_LIST_LIMIT, 50);
    assert_eq!(MAX_JOBS_LIST_LIMIT, 200);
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
