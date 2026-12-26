//! The MCP tool surface: one `ToolDef` per tool (name, description, minimum
//! tier and input schema). `scripts/check-versions.mjs` reads this file to
//! compare the surface with the contract and the tier counts.

use serde_json::json;
use shiori_api::CapabilityTier;

use super::ToolDef;
use super::fragments::{
    candidate_ref_schema, model_preview_selector_schema, placement_schema, rights_fields_schema,
    search_filters_schema, search_preview_schema, timed_preview_schema, timed_sampling_spec_schema,
};

pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "search_assets",
            description: "Search active assets by query and structured facts; optionally return numbered previews.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": { "type": "string" },
                    "filters": search_filters_schema(),
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
                    "cursor": { "type": "string" },
                    "result_level": { "type": "string", "enum": ["asset", "frame"] },
                    "preview": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "kind": { "type": "string", "enum": ["contact_sheet", "filmstrip"] },
                            "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
                            "inline": { "type": "boolean" },
                            "columns": { "type": "integer", "minimum": 1, "maximum": 16 }
                        },
                        "required": ["kind"]
                    }
                }
            }),
        },
        ToolDef {
            name: "get_assets",
            description: "Read full metadata, version, frame structure summary, lifecycle and source facts for one or more assets.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string" },
                                "version_id": { "type": "string" }
                            },
                            "required": ["asset_id"]
                        }
                    },
                    "candidate_set_id": { "type": "string" },
                    "candidate_indexes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 200,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 0 }
                    }
                }
            }),
        },
        ToolDef {
            name: "get_previews",
            description: "Generate a numbered frame, contact sheet, filmstrip, slot overlay, timed sampling board or model preview for a version.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "version_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["frame", "contact_sheet", "filmstrip", "slot_overlay", "model"] },
                    "sequence": { "type": "string" },
                    "frame_key": { "type": "string" },
                    "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
                    "columns": { "type": "integer", "minimum": 1, "maximum": 16 },
                    "candidate_set_id": { "type": "string" },
                    "candidate_index": { "type": "integer", "minimum": 0 },
                    "timed": timed_preview_schema(),
                    "model": model_preview_selector_schema()
                },
                "required": ["kind"]
            }),
        },
        ToolDef {
            name: "read_content",
            description: "Read original file bytes or a byte range for a specific version.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "version_id": { "type": "string" },
                    "file_role": { "type": "string", "enum": ["primary", "attachment", "atlas_metadata", "texture", "skeleton", "other", "manifest", "subtitle", "model", "material", "animation", "motion", "expression"] },
                    "ordinal": { "type": "integer", "minimum": 0 },
                    "offset": { "type": "integer", "minimum": 0 },
                    "max_bytes": { "type": "integer", "minimum": 1, "maximum": 16777216 }
                },
                "required": ["asset_id"]
            }),
        },
        ToolDef {
            name: "list_facets",
            description: "List controlled filter fields, values, aliases and effective candidate counts.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "filters": search_filters_schema(),
                    "fields": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": [
                                "asset_class", "mime", "frame_structure_mode", "transparent",
                                "has_alpha_channel", "slot_count", "playback_frame_count",
                                "fps", "loop", "tags", "series", "collection", "completeness",
                                "format_id", "format_subtype",
                                "model_family", "model_action", "model_skin", "model_expression",
                                "model_material", "model_motion_group",
                                "rights_status", "rights_review_status", "rights_license_scope",
                                "rights_responsible_party"
                            ]
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "get_job",
            description: "Read status and result of an import or other background job visible to this session.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "job_id": { "type": "string" }
                },
                "required": ["job_id"]
            }),
        },
        ToolDef {
            name: "update_metadata",
            description: "Patch or revert descriptive metadata for assets with revision preconditions; supports dry_run and per-item results.",
            min_tier: CapabilityTier::MetadataWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "atomic": { "type": "boolean" },
                    "approval_id": { "type": "string" },
                    "candidate_set_id": { "type": "string" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "index": { "type": "integer", "minimum": 0 },
                                "asset_id": { "type": "string" },
                                "expected_metadata_revision": { "type": "integer", "minimum": 1 },
                                "expected_version": { "type": "string" },
                                "mode": { "type": "string", "enum": ["merge", "fill_missing"] },
                                "patch": { "type": "object" },
                                "revert_to": { "type": "integer", "minimum": 1 },
                                "fields": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 10,
                                    "items": {
                                        "type": "string",
                                        "enum": [
                                            "title", "summary", "description", "category", "series",
                                            "applicable_scenes", "avoid_scenes", "notes", "tags",
                                            "relations"
                                        ]
                                    }
                                }
                            }
                        }
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDef {
            name: "update_collections",
            description: "Create, rename, delete virtual collections and manage their members with per-operation results.",
            min_tier: CapabilityTier::MetadataWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "atomic": { "type": "boolean" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "operations": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "op": {
                                    "type": "string",
                                    "enum": ["create", "rename", "delete", "add_members", "remove_members"]
                                },
                                "collection_id": { "type": "string" },
                                "name": { "type": "string" },
                                "description": { "type": "string", "maxLength": 1024 },
                                "expected_revision": { "type": "integer", "minimum": 1 },
                                "asset_ids": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 100,
                                    "items": { "type": "string" }
                                }
                            },
                            "required": ["op"]
                        }
                    }
                },
                "required": ["operations"]
            }),
        },
        ToolDef {
            name: "import_assets",
            description: "Plan, preview and commit imports from an authorized import root or one-time upload session; supports dry_run and asynchronous commit jobs.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "root_id": { "type": "string" },
                    "upload_id": { "type": "string" },
                    "manifest": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "items": {
                                "type": "array",
                                "minItems": 1,
                                "maxItems": 100,
                                "items": { "type": "object" }
                            }
                        },
                        "required": ["items"]
                    },
                    "preview_options": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
                            "columns": { "type": "integer", "minimum": 1, "maximum": 16 }
                        }
                    },
                    "draft_id": { "type": "string" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                }
            }),
        },
        ToolDef {
            name: "replace_asset_content",
            description: "Replace an asset's files with a new version using a new source file package, optionally reusing the current frame structure after validation.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "expected_version": { "type": "string" },
                    "root_id": { "type": "string" },
                    "upload_id": { "type": "string" },
                    "source": { "type": "string" },
                    "files": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "role": { "type": "string", "enum": ["attachment", "atlas_metadata", "texture", "skeleton", "other"] },
                                "source": { "type": "string" },
                                "name": { "type": "string" }
                            },
                            "required": ["role", "source"]
                        }
                    },
                    "frame_structure": { "type": "object" },
                    "reuse_frame_structure": { "type": "boolean" },
                    "dry_run": { "type": "boolean" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["asset_id", "expected_version", "source"]
            }),
        },
        ToolDef {
            name: "set_frame_structure",
            description: "Preview or apply FrameMap, sequence, FPS, duration, loop and pivot changes as a new asset version.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "expected_version": { "type": "string" },
                    "frame_structure": { "type": "object" },
                    "dry_run": { "type": "boolean" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["asset_id", "expected_version", "frame_structure"]
            }),
        },
        ToolDef {
            name: "move_assets",
            description: "Batch move assets to library placement paths with conflict detection and per-item results.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string" },
                                "expected_version": { "type": "string" },
                                "expected_placement": placement_schema(),
                                "placement": placement_schema()
                            },
                            "required": ["asset_id", "placement"]
                        }
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDef {
            name: "delete_assets",
            description: "Batch move active assets to the trash with retention deadlines and per-item results.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "approval_id": { "type": "string" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string" },
                                "expected_version": { "type": "string" }
                            },
                            "required": ["asset_id"]
                        }
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDef {
            name: "restore_assets",
            description: "Batch restore assets from the trash with placement conflict checks and per-item results.",
            min_tier: CapabilityTier::FullContentWrite,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string" },
                                "expected_version": { "type": "string" },
                                "placement": placement_schema()
                            },
                            "required": ["asset_id"]
                        }
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDef {
            name: "export_assets",
            description: "Submit an asynchronous controlled export of selected versions, frames or timed sampling range to an absolute destination directory outside the library and runtime; returns a job, delivery id and target path.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "target_dir": { "type": "string", "minLength": 1 },
                    "relative_dir": { "type": "string" },
                    "spec": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "mode": { "type": "string", "enum": ["frames", "source_files", "timed_frames"] },
                            "format": { "type": "string", "enum": ["png"] },
                            "selection": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {
                                    "scope": { "type": "string", "enum": ["sequence", "frames", "all"] },
                                    "sequence": { "type": "string" },
                                    "frame_keys": {
                                        "type": "array",
                                        "minItems": 1,
                                        "maxItems": 1024,
                                        "uniqueItems": true,
                                        "items": { "type": "string", "minLength": 1, "maxLength": 128 }
                                    }
                                }
                            },
                            "timed": timed_sampling_spec_schema()
                        }
                    },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string" },
                                "version_id": { "type": "string" }
                            },
                            "required": ["asset_id"]
                        }
                    },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["target_dir", "items"]
            }),
        },
        ToolDef {
            name: "find_similar",
            description: "Find active assets or frames visually similar to a reference asset/frame, timed point or candidate-set item using the current visual index.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "reference": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "asset_id": { "type": "string" },
                            "version_id": { "type": "string" },
                            "sequence_name": { "type": "string" },
                            "frame_key": { "type": "string" },
                            "track_id": { "type": "string", "minLength": 1 },
                            "time_ms": { "type": "integer", "minimum": 0 },
                            "candidate_set_id": { "type": "string" },
                            "index": { "type": "integer", "minimum": 0 }
                        }
                    },
                    "granularity": { "type": "string", "enum": ["asset", "frame"] },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 },
                    "filters": search_filters_schema(),
                    "preview": search_preview_schema(),
                    "exclude_same_asset": { "type": "boolean" },
                    "include_identical_sources": { "type": "boolean" },
                    "cursor": { "type": "string" }
                },
                "required": ["reference"]
            }),
        },
        ToolDef {
            name: "manage_candidates",
            description: "Create, read, update, list, preview or delete session-scoped candidate sets of ordered asset/frame references.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "get", "update", "delete", "list", "preview"]
                    },
                    "candidate_set_id": { "type": "string" },
                    "name": { "type": "string" },
                    "capacity": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "ttl_seconds": { "type": "integer", "minimum": 60, "maximum": 604800 },
                    "items": {
                        "type": "array",
                        "items": candidate_ref_schema()
                    },
                    "expected_revision": { "type": "integer", "minimum": 1 },
                    "mode": { "type": "string", "enum": ["replace", "append"] },
                    "include_assets": { "type": "boolean" },
                    "index": { "type": "integer", "minimum": 0 },
                    "kind": { "type": "string", "enum": ["frame", "contact_sheet", "filmstrip", "slot_overlay"] },
                    "sequence": { "type": "string" },
                    "frame_key": { "type": "string" },
                    "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
                    "columns": { "type": "integer", "minimum": 1, "maximum": 16 },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128 }
                },
                "required": ["action"]
            }),
        },
        ToolDef {
            name: "cancel_job",
            description: "Request cancellation of a queued or running job owned by this session, or read cancellation outcome and published outputs for a terminal job.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "job_id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["job_id"]
            }),
        },
        ToolDef {
            name: "get_capabilities",
            description: "Read this session's effective tier, job scope, candidate-set limits and visible MCP tools.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        ToolDef {
            name: "get_rights",
            description: "Read authoritative rights facts (known/unknown per field), revision, derived status, sources and optional history for one asset.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "fields": rights_fields_schema(),
                    "include_history": { "type": "boolean" }
                },
                "required": ["asset_id"]
            }),
        },
        ToolDef {
            name: "inspect_content",
            description: "Inspect content format capabilities, parsed profiles, timed tracks/units, controlled previews including model selectors, audition clips and model summaries.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["formats", "inspect", "units", "read_unit", "preview", "audition"]
                    },
                    "asset_id": { "type": "string" },
                    "version_id": { "type": "string" },
                    "include_units": { "type": "boolean" },
                    "units_limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "units_cursor": { "type": "string" },
                    "kind": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                    "cursor": { "type": "string" },
                    "unit_id": { "type": "string" },
                    "offset": { "type": "integer", "minimum": 0 },
                    "max_chars": { "type": "integer", "minimum": 1, "maximum": 65536 },
                    "page": { "type": "integer", "minimum": 1 },
                    "time_ms": { "type": "integer", "minimum": 0 },
                    "track_id": { "type": "string", "minLength": 1 },
                    "start_ms": { "type": "integer", "minimum": 0 },
                    "end_ms": { "type": "integer", "minimum": 1 },
                    "duration_ms": { "type": "integer", "minimum": 1 },
                    "sample_rate_hz": { "type": "integer", "minimum": 8000, "maximum": 48000 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": 2 },
                    "inline": { "type": "boolean" },
                    "selector": model_preview_selector_schema()
                },
                "required": ["action"]
            }),
        },
    ]
}
