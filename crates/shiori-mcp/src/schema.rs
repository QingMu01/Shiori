//! MCP tool schemas (docs/contracts/mcp.md §3) and strict argument validation.

use serde_json::{Map, Value, json};
use shiori_api::{ApiError, CapabilityTier, ErrorCode};

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub min_tier: CapabilityTier,
    pub input_schema: Value,
}

pub fn tier_allows(min_tier: CapabilityTier, tier: CapabilityTier) -> bool {
    match min_tier {
        CapabilityTier::ReadOnly => true,
        CapabilityTier::MetadataWrite => matches!(
            tier,
            CapabilityTier::MetadataWrite | CapabilityTier::FullContentWrite
        ),
        CapabilityTier::FullContentWrite => matches!(tier, CapabilityTier::FullContentWrite),
    }
}

fn search_filters_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "asset_class": { "type": "string", "enum": ["static_image", "frame_sequence", "document", "timed_media", "model", "bundle", "opaque"] },
            "mime": { "type": "string" },
            "format_id": { "type": "string", "minLength": 1 },
            "format_subtype": { "type": "string", "minLength": 1 },
            "model_family": { "type": "string", "minLength": 1 },
            "model_action": { "type": "string", "minLength": 1 },
            "model_skin": { "type": "string", "minLength": 1 },
            "model_expression": { "type": "string", "minLength": 1 },
            "model_material": { "type": "string", "minLength": 1 },
            "model_motion_group": { "type": "string", "minLength": 1 },
            "width": { "type": "integer", "minimum": 1 },
            "height": { "type": "integer", "minimum": 1 },
            "cell_size": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 }
                },
                "required": ["width", "height"]
            },
            "transparent": { "type": "boolean" },
            "has_alpha_channel": { "type": "boolean" },
            "frame_structure_mode": { "type": "string", "enum": ["single", "grid", "explicit", "files", "none"] },
            "slot_count": { "type": "integer", "minimum": 1 },
            "playback_frame_count": { "type": "integer", "minimum": 1 },
            "fps": { "type": "number", "exclusiveMinimum": 0 },
            "loop": { "type": "boolean" },
            "missing_fields": {
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": [
                        "title", "summary", "description", "category", "series",
                        "applicable_scenes", "avoid_scenes", "notes", "tags",
                        "relations", "collections"
                    ]
                }
            },
            "tags": { "type": "array", "items": { "type": "string" } },
            "collection_ids": {
                "type": "array",
                "minItems": 1,
                "maxItems": 50,
                "items": { "type": "string" }
            },
            "series": { "type": "string" },
            "rights_status": { "type": "string", "enum": ["valid", "expired", "unknown"] },
            "rights_review_status": { "type": "string", "enum": ["unknown", "unreviewed", "accepted", "rejected"] },
            "rights_license_scope": { "type": "string" },
            "rights_responsible_party": { "type": "string" },
            "rights_missing_fields": {
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": [
                        "source_credential", "license_scope", "valid_from", "valid_until",
                        "responsible_party", "review_status", "note"
                    ]
                }
            }
        }
    })
}

fn rights_fields_schema() -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "string",
            "enum": [
                "source_credential", "license_scope", "valid_from", "valid_until",
                "responsible_party", "review_status", "note"
            ]
        }
    })
}

fn placement_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    })
}

fn candidate_ref_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "asset_id": { "type": "string" },
            "version_id": { "type": "string" },
            "sequence_name": { "type": "string" },
            "frame_key": { "type": "string" }
        },
        "required": ["asset_id"]
    })
}

fn search_preview_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "kind": { "type": "string", "enum": ["contact_sheet", "filmstrip"] },
            "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
            "inline": { "type": "boolean" },
            "columns": { "type": "integer", "minimum": 1, "maximum": 16 }
        },
        "required": ["kind"]
    })
}

fn model_preview_selector_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "views": {
                "type": "array",
                "minItems": 1,
                "maxItems": 16,
                "items": { "type": "string", "enum": ["front", "right", "back", "top"] }
            },
            "view": { "type": "string", "enum": ["front", "right", "back", "top"] },
            "skin": { "type": "string", "minLength": 1 },
            "animation": { "type": "string", "minLength": 1 },
            "expression": { "type": "string", "minLength": 1 },
            "sample_ms": { "type": "integer", "minimum": 0 },
            "time_ms": { "type": "integer", "minimum": 0 },
            "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
            "width": { "type": "integer", "minimum": 16, "maximum": 512 },
            "height": { "type": "integer", "minimum": 16, "maximum": 512 },
            "columns": { "type": "integer", "minimum": 1, "maximum": 16 }
        }
    })
}

fn rational_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "num": { "type": "integer", "minimum": 1 },
            "den": { "type": "integer", "minimum": 1 }
        },
        "required": ["num", "den"]
    })
}

fn timed_sampling_spec_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "track_id": { "type": "string", "minLength": 1 },
            "start_ms": { "type": "integer", "minimum": 0 },
            "end_ms": { "type": "integer", "minimum": 1 },
            "sample_rate_hz": rational_schema(),
            "playback_fps": rational_schema()
        },
        "required": ["start_ms", "end_ms", "sample_rate_hz"]
    })
}

fn timed_preview_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "track_id": { "type": "string", "minLength": 1 },
            "start_ms": { "type": "integer", "minimum": 0 },
            "end_ms": { "type": "integer", "minimum": 1 },
            "sample_rate_hz": rational_schema(),
            "playback_fps": rational_schema()
        },
        "required": ["start_ms", "end_ms", "sample_rate_hz"]
    })
}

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

pub fn tool_schema(name: &str) -> Option<Value> {
    tool_defs()
        .into_iter()
        .find(|definition| definition.name == name)
        .map(|definition| definition.input_schema)
}

pub fn visible_tool_names(tier: CapabilityTier) -> Vec<&'static str> {
    tool_defs()
        .into_iter()
        .filter(|definition| tier_allows(definition.min_tier, tier))
        .map(|definition| definition.name)
        .collect()
}

fn invalid(message: String, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn join_path(parent: &str, segment: &str) -> String {
    if parent.is_empty() {
        segment.to_string()
    } else {
        format!("{parent}.{segment}")
    }
}

fn array_path(parent: &str, index: usize) -> String {
    if parent.is_empty() {
        format!("[{index}]")
    } else {
        format!("{parent}[{index}]")
    }
}

fn is_integer(value: &Value) -> bool {
    value.as_i64().is_some() || value.as_u64().is_some()
}

fn validate_value(schema: &Value, value: &Value, field: &str) -> Result<(), ApiError> {
    if let Some(expected_type) = schema.get("type").and_then(Value::as_str) {
        match expected_type {
            "object" => {
                let Some(object) = value.as_object() else {
                    return Err(invalid(
                        format!("argument `{field}` must be an object"),
                        field,
                        "invalid_type",
                    ));
                };
                let properties = schema.get("properties").and_then(Value::as_object);
                if let Some(required) = schema.get("required").and_then(Value::as_array) {
                    for name in required {
                        if let Some(name) = name.as_str()
                            && !object.contains_key(name)
                        {
                            let path_name = join_path(field, name);
                            return Err(invalid(
                                format!("missing required argument `{path_name}`"),
                                &path_name,
                                "missing_field",
                            ));
                        }
                    }
                }
                if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                    for key in object.keys() {
                        let known = properties.is_some_and(|map| map.contains_key(key));
                        if !known {
                            let path_name = join_path(field, key);
                            return Err(invalid(
                                format!("unknown argument `{path_name}`"),
                                &path_name,
                                "unknown_field",
                            ));
                        }
                    }
                }
                if let Some(properties) = properties {
                    for (key, property_schema) in properties {
                        if let Some(child) = object.get(key) {
                            validate_value(property_schema, child, &join_path(field, key))?;
                        }
                    }
                }
            }
            "array" => {
                let Some(items) = value.as_array() else {
                    return Err(invalid(
                        format!("argument `{field}` must be an array"),
                        field,
                        "invalid_type",
                    ));
                };
                if let Some(minimum) = schema.get("minItems").and_then(Value::as_u64)
                    && (items.len() as u64) < minimum
                {
                    return Err(invalid(
                        format!("argument `{field}` must contain at least {minimum} items"),
                        field,
                        "out_of_range",
                    ));
                }
                if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64)
                    && (items.len() as u64) > maximum
                {
                    return Err(invalid(
                        format!("argument `{field}` must contain at most {maximum} items"),
                        field,
                        "out_of_range",
                    ));
                }
                if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
                    for (index, item) in items.iter().enumerate() {
                        if items[..index].iter().any(|previous| previous == item) {
                            return Err(invalid(
                                format!("argument `{field}` must contain unique items"),
                                field,
                                "invalid_value",
                            ));
                        }
                    }
                }
                if let Some(item_schema) = schema.get("items") {
                    for (index, item) in items.iter().enumerate() {
                        validate_value(item_schema, item, &array_path(field, index))?;
                    }
                }
            }
            "string" => {
                let Some(text) = value.as_str() else {
                    return Err(invalid(
                        format!("argument `{field}` must be a string"),
                        field,
                        "invalid_type",
                    ));
                };
                if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
                    && !allowed
                        .iter()
                        .any(|candidate| candidate.as_str() == Some(text))
                {
                    return Err(invalid(
                        format!("argument `{field}` has an invalid value"),
                        field,
                        "invalid_value",
                    ));
                }
                let length = text.chars().count() as u64;
                if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64)
                    && length < minimum
                {
                    return Err(invalid(
                        format!("argument `{field}` is shorter than {minimum}"),
                        field,
                        "out_of_range",
                    ));
                }
                if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64)
                    && length > maximum
                {
                    return Err(invalid(
                        format!("argument `{field}` is longer than {maximum}"),
                        field,
                        "out_of_range",
                    ));
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    return Err(invalid(
                        format!("argument `{field}` must be a boolean"),
                        field,
                        "invalid_type",
                    ));
                }
            }
            "integer" => {
                if !is_integer(value) {
                    return Err(invalid(
                        format!("argument `{field}` must be an integer"),
                        field,
                        "invalid_type",
                    ));
                }
                if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
                    && value.as_f64().is_some_and(|number| number < minimum)
                {
                    return Err(invalid(
                        format!("argument `{field}` is below minimum {minimum}"),
                        field,
                        "out_of_range",
                    ));
                }
                if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
                    && value.as_f64().is_some_and(|number| number > maximum)
                {
                    return Err(invalid(
                        format!("argument `{field}` is above maximum {maximum}"),
                        field,
                        "out_of_range",
                    ));
                }
            }
            "number" => {
                let Some(number) = value.as_f64() else {
                    return Err(invalid(
                        format!("argument `{field}` must be a number"),
                        field,
                        "invalid_type",
                    ));
                };
                if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
                    && number < minimum
                {
                    return Err(invalid(
                        format!("argument `{field}` is below minimum {minimum}"),
                        field,
                        "out_of_range",
                    ));
                }
                if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
                    && number > maximum
                {
                    return Err(invalid(
                        format!("argument `{field}` is above maximum {maximum}"),
                        field,
                        "out_of_range",
                    ));
                }
                if let Some(minimum) = schema.get("exclusiveMinimum").and_then(Value::as_f64)
                    && number <= minimum
                {
                    return Err(invalid(
                        format!("argument `{field}` must be greater than {minimum}"),
                        field,
                        "out_of_range",
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_idempotency_key(arguments: &Value) -> Result<(), ApiError> {
    let Some(key) = arguments.get("idempotency_key").and_then(Value::as_str) else {
        return Ok(());
    };
    let valid = !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(invalid(
            "idempotency_key may only contain A-Za-z0-9._:- (1-128 characters)".to_string(),
            "idempotency_key",
            "invalid_value",
        ))
    }
}

fn require_field(
    object: &serde_json::Map<String, Value>,
    name: &str,
    prefix: &str,
) -> Result<(), ApiError> {
    if object.contains_key(name) {
        Ok(())
    } else {
        let field = join_path(prefix, name);
        Err(invalid(
            format!("missing required argument `{field}`"),
            &field,
            "missing_field",
        ))
    }
}

fn forbid_field(
    object: &serde_json::Map<String, Value>,
    name: &str,
    prefix: &str,
) -> Result<(), ApiError> {
    if object.contains_key(name) {
        let field = join_path(prefix, name);
        Err(invalid(
            format!("unknown argument `{field}`"),
            &field,
            "unknown_field",
        ))
    } else {
        Ok(())
    }
}

fn validate_get_assets(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let has_candidate = object.contains_key("candidate_set_id");
    let has_indexes = object.contains_key("candidate_indexes");
    if has_candidate {
        if object.contains_key("items") {
            return Err(invalid(
                "items cannot be combined with candidate_set_id".to_string(),
                "items",
                "invalid_value",
            ));
        }
        return Ok(());
    }
    if has_indexes {
        return Err(invalid(
            "candidate_indexes requires candidate_set_id".to_string(),
            "candidate_set_id",
            "missing_field",
        ));
    }
    if !object.contains_key("items") {
        return Err(invalid(
            "missing required argument `items`".to_string(),
            "items",
            "missing_field",
        ));
    }
    Ok(())
}

fn validate_model_selector_aliases(
    object: &Map<String, Value>,
    field: &str,
) -> Result<(), ApiError> {
    if object.contains_key("view") && object.contains_key("views") {
        return Err(invalid(
            format!("`{field}.view` cannot be combined with `{field}.views`"),
            &format!("{field}.view"),
            "invalid_value",
        ));
    }
    if object.contains_key("time_ms") && object.contains_key("sample_ms") {
        return Err(invalid(
            format!("`{field}.time_ms` cannot be combined with `{field}.sample_ms`"),
            &format!("{field}.time_ms"),
            "invalid_value",
        ));
    }
    Ok(())
}

fn validate_get_previews(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let has_candidate_set = object.contains_key("candidate_set_id");
    let has_candidate_index = object.contains_key("candidate_index");
    let kind = object.get("kind").and_then(Value::as_str);
    let has_model = object.contains_key("model");
    if kind == Some("model") || has_model {
        if kind != Some("model") {
            return Err(invalid(
                "model previews require kind=model".to_string(),
                "kind",
                "invalid_value",
            ));
        }
        if object.contains_key("timed") {
            return Err(invalid(
                "timed and model preview modes are mutually exclusive".to_string(),
                "timed",
                "invalid_value",
            ));
        }
        if has_candidate_set || has_candidate_index {
            return Err(invalid(
                "model previews require asset_id and cannot use candidate references".to_string(),
                "candidate_set_id",
                "invalid_value",
            ));
        }
        for forbidden in ["sequence", "frame_key"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with model"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        if !object.contains_key("asset_id") {
            return Err(invalid(
                "missing required argument `asset_id`".to_string(),
                "asset_id",
                "missing_field",
            ));
        }
        if let Some(model) = object.get("model").and_then(Value::as_object) {
            validate_model_selector_aliases(model, "model")?;
        }
        return Ok(());
    }
    if let Some(timed) = object.get("timed").and_then(Value::as_object) {
        if has_candidate_set || has_candidate_index {
            return Err(invalid(
                "timed previews require asset_id and cannot use candidate references".to_string(),
                "candidate_set_id",
                "invalid_value",
            ));
        }
        if !object.contains_key("asset_id") {
            return Err(invalid(
                "missing required argument `asset_id`".to_string(),
                "asset_id",
                "missing_field",
            ));
        }
        for forbidden in ["sequence", "frame_key"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with timed"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        match kind {
            Some("filmstrip" | "contact_sheet") => {}
            _ => {
                return Err(invalid(
                    "timed preview kind must be filmstrip or contact_sheet".to_string(),
                    "kind",
                    "invalid_value",
                ));
            }
        }
        let _ = timed;
        return Ok(());
    }
    if has_candidate_set || has_candidate_index {
        if !has_candidate_set {
            return Err(invalid(
                "missing required argument `candidate_set_id`".to_string(),
                "candidate_set_id",
                "missing_field",
            ));
        }
        if !has_candidate_index {
            return Err(invalid(
                "missing required argument `candidate_index`".to_string(),
                "candidate_index",
                "missing_field",
            ));
        }
        for forbidden in ["asset_id", "version_id"] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with candidate_set_id"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        return Ok(());
    }
    if !object.contains_key("asset_id") {
        return Err(invalid(
            "missing required argument `asset_id`".to_string(),
            "asset_id",
            "missing_field",
        ));
    }
    Ok(())
}

fn validate_find_similar(arguments: &Value) -> Result<(), ApiError> {
    let Some(reference) = arguments.get("reference").and_then(Value::as_object) else {
        return Ok(());
    };
    let has_asset = reference.contains_key("asset_id");
    let has_candidate_set = reference.contains_key("candidate_set_id");
    let has_index = reference.contains_key("index");
    let invalid_reference = || {
        invalid(
            "reference must provide asset_id or candidate_set_id with index".to_string(),
            "reference",
            "invalid_reference",
        )
    };
    if has_candidate_set || has_index {
        if !(has_candidate_set && has_index) {
            return Err(invalid_reference());
        }
        if has_asset
            || reference.contains_key("version_id")
            || reference.contains_key("sequence_name")
            || reference.contains_key("frame_key")
            || reference.contains_key("track_id")
            || reference.contains_key("time_ms")
        {
            return Err(invalid_reference());
        }
        return Ok(());
    }
    if has_asset {
        return Ok(());
    }
    Err(invalid_reference())
}

fn validate_manage_candidates(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let Some(action) = object.get("action").and_then(Value::as_str) else {
        return Ok(());
    };
    let allowed: &[&str] = match action {
        "create" => &[
            "action",
            "name",
            "capacity",
            "ttl_seconds",
            "items",
            "idempotency_key",
        ],
        "get" => &["action", "candidate_set_id", "include_assets"],
        "update" => &[
            "action",
            "candidate_set_id",
            "expected_revision",
            "name",
            "capacity",
            "ttl_seconds",
            "mode",
            "items",
            "idempotency_key",
        ],
        "delete" => &["action", "candidate_set_id", "idempotency_key"],
        "list" => &["action", "include_assets"],
        "preview" => &[
            "action",
            "candidate_set_id",
            "index",
            "kind",
            "sequence",
            "frame_key",
            "background",
            "columns",
        ],
        _ => return Ok(()),
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(
                format!("unknown argument `{key}` for `{action}`"),
                key,
                "unknown_field",
            ));
        }
    }
    match action {
        "get" | "update" | "delete" => require_field(object, "candidate_set_id", "")?,
        "preview" => {
            require_field(object, "candidate_set_id", "")?;
            require_field(object, "index", "")?;
            require_field(object, "kind", "")?;
        }
        _ => {}
    }
    Ok(())
}

fn validate_update_metadata(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let candidate_mode = arguments
        .as_object()
        .is_some_and(|object| object.contains_key("candidate_set_id"));
    let Some(items) = arguments.get("items").and_then(Value::as_array) else {
        return Ok(());
    };
    if candidate_mode {
        for (index, item) in items.iter().enumerate() {
            let Some(object) = item.as_object() else {
                continue;
            };
            let prefix = format!("items[{index}]");
            require_field(object, "index", &prefix)?;
            require_field(object, "patch", &prefix)?;
            for forbidden in [
                "asset_id",
                "expected_metadata_revision",
                "expected_version",
                "revert_to",
                "fields",
            ] {
                forbid_field(object, forbidden, &prefix)?;
            }
        }
        return Ok(());
    }
    let mut action: Option<&str> = None;
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            continue;
        };
        let prefix = format!("items[{index}]");
        forbid_field(object, "index", &prefix)?;
        require_field(object, "asset_id", &prefix)?;
        require_field(object, "expected_metadata_revision", &prefix)?;
        let has_patch = object.contains_key("patch");
        let has_revert = object.contains_key("revert_to");
        match (has_patch, has_revert) {
            (true, true) => {
                return Err(invalid(
                    format!("`{prefix}` must carry only one of patch or revert_to"),
                    &format!("{prefix}.patch"),
                    "invalid_value",
                ));
            }
            (false, false) => {
                return Err(invalid(
                    format!("`{prefix}` must carry one of patch or revert_to"),
                    &format!("{prefix}.patch"),
                    "invalid_value",
                ));
            }
            _ => {}
        }
        if has_patch {
            if object.contains_key("fields") {
                return Err(invalid(
                    format!("`{prefix}.fields` is only allowed with revert_to"),
                    &format!("{prefix}.fields"),
                    "invalid_value",
                ));
            }
            if action == Some("revert_to") {
                return Err(invalid(
                    "all items must use the same action (patch or revert_to)".to_string(),
                    "items",
                    "invalid_value",
                ));
            }
            action = Some("patch");
        } else {
            if object.contains_key("mode") {
                return Err(invalid(
                    format!("`{prefix}.mode` is only allowed with patch"),
                    &format!("{prefix}.mode"),
                    "invalid_value",
                ));
            }
            if action == Some("patch") {
                return Err(invalid(
                    "all items must use the same action (patch or revert_to)".to_string(),
                    "items",
                    "invalid_value",
                ));
            }
            action = Some("revert_to");
        }
    }
    Ok(())
}

fn validate_update_collections(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(operations) = arguments.get("operations").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, operation) in operations.iter().enumerate() {
        let Some(object) = operation.as_object() else {
            continue;
        };
        let Some(op) = object.get("op").and_then(Value::as_str) else {
            continue;
        };
        let require = |name: &str| -> Result<(), ApiError> {
            if object.contains_key(name) {
                Ok(())
            } else {
                let field = format!("operations[{index}].{name}");
                Err(invalid(
                    format!("missing required argument `{field}`"),
                    &field,
                    "missing_field",
                ))
            }
        };
        let forbid = |name: &str| -> Result<(), ApiError> {
            if object.contains_key(name) {
                let field = format!("operations[{index}].{name}");
                Err(invalid(
                    format!("unknown argument `{field}` for `{op}`"),
                    &field,
                    "unknown_field",
                ))
            } else {
                Ok(())
            }
        };
        match op {
            "create" => {
                require("name")?;
                forbid("collection_id")?;
                forbid("expected_revision")?;
                forbid("asset_ids")?;
            }
            "rename" => {
                require("collection_id")?;
                if !object.contains_key("name") && !object.contains_key("description") {
                    let field = format!("operations[{index}].name");
                    return Err(invalid(
                        format!("`{field}` or description is required"),
                        &field,
                        "missing_field",
                    ));
                }
                forbid("asset_ids")?;
            }
            "delete" => {
                require("collection_id")?;
                forbid("name")?;
                forbid("description")?;
                forbid("asset_ids")?;
            }
            "add_members" | "remove_members" => {
                require("collection_id")?;
                require("asset_ids")?;
                forbid("name")?;
                forbid("description")?;
                forbid("expected_revision")?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_import_assets(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    if object.contains_key("draft_id") {
        for forbidden in [
            "root_id",
            "upload_id",
            "manifest",
            "dry_run",
            "preview_options",
        ] {
            if object.contains_key(forbidden) {
                return Err(invalid(
                    format!("`{forbidden}` is not allowed with draft_id"),
                    forbidden,
                    "invalid_value",
                ));
            }
        }
        return Ok(());
    }
    if !object.contains_key("manifest") {
        return Err(invalid(
            "missing required argument `manifest`".to_string(),
            "manifest",
            "missing_field",
        ));
    }
    match (
        object.contains_key("root_id"),
        object.contains_key("upload_id"),
    ) {
        (true, true) => Err(invalid(
            "root_id and upload_id are mutually exclusive".to_string(),
            "upload_id",
            "invalid_value",
        )),
        (false, false) => Err(invalid(
            "one of root_id or upload_id is required".to_string(),
            "root_id",
            "missing_field",
        )),
        _ => Ok(()),
    }
}

fn validate_replace_asset_content(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    match (
        object.contains_key("root_id"),
        object.contains_key("upload_id"),
    ) {
        (true, true) => {
            return Err(invalid(
                "root_id and upload_id are mutually exclusive".to_string(),
                "upload_id",
                "invalid_value",
            ));
        }
        (false, false) => {
            return Err(invalid(
                "one of root_id or upload_id is required".to_string(),
                "root_id",
                "missing_field",
            ));
        }
        _ => {}
    }
    if object.contains_key("frame_structure")
        && object.get("reuse_frame_structure").and_then(Value::as_bool) == Some(true)
    {
        return Err(invalid(
            "frame_structure cannot be combined with reuse_frame_structure=true".to_string(),
            "reuse_frame_structure",
            "conflicting_frame_structure_options",
        ));
    }
    Ok(())
}

fn validate_inspect_content(arguments: &Value) -> Result<(), ApiError> {
    let Some(object) = arguments.as_object() else {
        return Ok(());
    };
    let Some(action) = object.get("action").and_then(Value::as_str) else {
        return Ok(());
    };
    let allowed: &[&str] = match action {
        "formats" => &["action"],
        "inspect" => &[
            "action",
            "asset_id",
            "version_id",
            "include_units",
            "units_limit",
            "units_cursor",
        ],
        "units" => &[
            "action",
            "asset_id",
            "version_id",
            "kind",
            "limit",
            "cursor",
        ],
        "read_unit" => &[
            "action",
            "asset_id",
            "version_id",
            "unit_id",
            "offset",
            "max_chars",
        ],
        "preview" => &[
            "action",
            "asset_id",
            "version_id",
            "unit_id",
            "page",
            "time_ms",
            "max_chars",
            "limit",
            "kind",
            "selector",
        ],
        "audition" => &[
            "action",
            "asset_id",
            "version_id",
            "track_id",
            "start_ms",
            "end_ms",
            "duration_ms",
            "sample_rate_hz",
            "channels",
            "inline",
        ],
        _ => return Ok(()),
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(
                format!("unknown argument `{key}` for `{action}`"),
                key,
                "unknown_field",
            ));
        }
    }
    match action {
        "inspect" | "units" | "preview" => require_field(object, "asset_id", "")?,
        "read_unit" => {
            require_field(object, "asset_id", "")?;
            require_field(object, "unit_id", "")?;
        }
        "audition" => {
            require_field(object, "asset_id", "")?;
            require_field(object, "start_ms", "")?;
        }
        _ => {}
    }
    if action == "preview"
        && let Some(selector) = object.get("selector").and_then(Value::as_object)
    {
        validate_model_selector_aliases(selector, "selector")?;
    }
    Ok(())
}

pub fn validate_tool_arguments(tool: &str, arguments: &Value) -> Result<(), ApiError> {
    let Some(schema) = tool_schema(tool) else {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, format!("unknown tool `{tool}`"))
                .with_detail("reason", "unknown_tool")
                .with_detail("tool", tool),
        );
    };
    if !arguments.is_object() {
        return Err(invalid(
            "tool arguments must be an object".to_string(),
            "arguments",
            "invalid_type",
        ));
    }
    validate_value(&schema, arguments, "")?;
    match tool {
        "get_assets" => validate_get_assets(arguments),
        "get_previews" => validate_get_previews(arguments),
        "find_similar" => validate_find_similar(arguments),
        "manage_candidates" => validate_manage_candidates(arguments),
        "update_metadata" => validate_update_metadata(arguments),
        "update_collections" => validate_update_collections(arguments),
        "import_assets" => validate_import_assets(arguments),
        "replace_asset_content" => validate_replace_asset_content(arguments),
        "inspect_content" => validate_inspect_content(arguments),
        "set_frame_structure"
        | "move_assets"
        | "delete_assets"
        | "restore_assets"
        | "export_assets" => validate_idempotency_key(arguments),
        _ => Ok(()),
    }
}
