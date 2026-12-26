use super::support::*;
use super::*;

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
