//! The MCP tool surface: one `ToolDef` per tool (name, description, minimum
//! tier and input schema). `scripts/check-versions.mjs` reads this file to
//! compare the surface with the contract and the tier counts.

use serde_json::json;
use shiori_api::CapabilityTier;

use super::ToolDef;
use super::fragments::{
    candidate_ref_schema, libraries_selector_schema, library_selector_schema,
    model_preview_selector_schema, placement_schema, rights_fields_schema, search_filters_schema,
    search_preview_schema, timed_preview_schema, timed_sampling_spec_schema,
};

pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "search_assets",
            description: "Search active assets by query and structured facts; optionally return per-card numbered previews (preview renders one image per card, not a combined cross-card sheet; inline=true embeds one PNG block per card within budget and results report inline_preview_returned/inline_preview_omitted counts; preview resource_link URIs (shiori://preview/<preview_id>) are readable via resources/read). filters.category matches exact trimmed authoritative metadata.category; request the category facet explicitly via list_facets.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "library": library_selector_schema(),
                    "libraries": libraries_selector_schema(),
                    "query": {
                        "type": "string",
                        "description": "Free-text query (titles, tags, aliases, OCR/content text, filenames). Omit with filters.missing_fields to page assets whose metadata is missing."
                    },
                    "filters": search_filters_schema(),
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum cards per page (1-50). Pass the previous next_cursor as cursor to continue."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Opaque pagination cursor returned as next_cursor by the previous search with the same query, filters and result_level."
                    },
                    "result_level": {
                        "type": "string",
                        "enum": ["asset", "frame"],
                        "description": "asset returns one card per asset (default); frame returns frame-level cards; cursors are bound to this value."
                    },
                    "preview": search_preview_schema()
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
                    "library": library_selector_schema(),
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Asset references to read (1-100) in asset mode; mutually exclusive with candidate_set_id/candidate_indexes mode.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string", "description": "Asset UUID." },
                                "version_id": { "type": "string", "description": "Optional explicit version UUID; defaults to the current version." }
                            },
                            "required": ["asset_id"]
                        }
                    },
                    "candidate_set_id": {
                        "type": "string",
                        "description": "Candidate-set mode: read stored candidate references from this session candidate set instead of items; requires no items."
                    },
                    "candidate_indexes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 200,
                        "uniqueItems": true,
                        "description": "Candidate-set mode only: 0-based candidate indexes to resolve (1-200 unique); omit to read all candidates.",
                        "items": { "type": "integer", "minimum": 0 }
                    }
                }
            }),
        },
        ToolDef {
            name: "get_previews",
            description: "Generate a numbered frame, contact sheet, filmstrip, slot overlay, timed sampling board or model preview for a version. Each preview image is returned with a preview resource_link URI (shiori://preview/<preview_id>) readable via resources/read.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "library": library_selector_schema(),
                    "asset_id": { "type": "string", "description": "Asset UUID; required in asset, timed and model modes, forbidden in candidate mode." },
                    "version_id": { "type": "string", "description": "Optional explicit version UUID; defaults to the current version." },
                    "kind": {
                        "type": "string",
                        "enum": ["frame", "contact_sheet", "filmstrip", "slot_overlay", "model"],
                        "description": "Preview type. frame requires frame_key or frame_selector; contact_sheet/filmstrip/slot_overlay cover frame layouts; model (or providing model) triggers model preview mode."
                    },
                    "sequence": { "type": "string", "description": "Optional sequence name for frame-sequence previews." },
                    "frame_key": { "type": "string", "description": "Specific frame key such as f00; required when kind=frame unless frame_selector is provided, and forbidden in timed/model/candidate modes." },
                    "frame_selector": {
                        "type": "string",
                        "enum": ["representative"],
                        "description": "Frame selection strategy for kind=frame when frame_key is omitted: representative prefers the derived representative frame, then the first non-empty frame of the default sequence, then the first non-empty FrameMap frame, then f00/first. Mutually exclusive with frame_key and forbidden for other kinds or timed/model modes."
                    },
                    "background": {
                        "type": "string",
                        "enum": ["checkerboard", "light", "dark"],
                        "description": "Preview backdrop."
                    },
                    "columns": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 16,
                        "description": "Grid columns for contact_sheet (1-16)."
                    },
                    "max_size": {
                        "type": "integer",
                        "minimum": 16,
                        "maximum": 2048,
                        "description": "Optional longest-side cap for the returned preview PNG bytes (16-2048); only affects image bytes returned via previews.read, not the manifest or preview_id."
                    },
                    "candidate_set_id": { "type": "string", "description": "Candidate mode: session candidate-set ID; requires candidate_index and forbids asset_id/version_id." },
                    "candidate_index": { "type": "integer", "minimum": 0, "description": "Candidate mode: 0-based candidate index; requires candidate_set_id." },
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
                    "library": library_selector_schema(),
                    "asset_id": { "type": "string", "description": "Asset UUID." },
                    "version_id": { "type": "string", "description": "Optional explicit version UUID; defaults to the current version." },
                    "file_role": {
                        "type": "string",
                        "enum": ["primary", "attachment", "atlas_metadata", "texture", "skeleton", "other", "manifest", "subtitle", "model", "material", "animation", "motion", "expression"],
                        "description": "File role within the version package; defaults to primary."
                    },
                    "ordinal": { "type": "integer", "minimum": 0, "description": "0-based ordinal among files sharing file_role; defaults to 0." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Byte offset to read from (default 0); combine with max_bytes for chunked reads." },
                    "max_bytes": { "type": "integer", "minimum": 1, "maximum": 16777216, "description": "Maximum bytes to return (1-16777216); chunk/truncated bytes are returned in structuredContent.data_base64." }
                },
                "required": ["asset_id"]
            }),
        },
        ToolDef {
            name: "list_facets",
            description: "List controlled filter fields, values, aliases and effective candidate counts; category facets require explicit fields and unreadable fields return out_of_scope.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "library": library_selector_schema(),
                    "filters": search_filters_schema(),
                    "fields": {
                        "type": "array",
                        "description": "Facet field names to compute; omit for the default 12 facets (category is not included). Format, model, completeness, rights and category facets must be requested explicitly. category counts come from authoritative metadata.category (missing/blank values count as unknown_count); restricted subjects without read access to category get out_of_scope.",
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
                                "rights_responsible_party", "category"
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
                    "library": library_selector_schema(),
                    "job_id": { "type": "string", "description": "Job UUID returned by asynchronous commands (import commit, export, media index, analysis, save_as)." }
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Simulate the batch without writing; per-item results show what would change."
                    },
                    "atomic": {
                        "type": "boolean",
                        "description": "Abort the whole batch with no changes if any item fails."
                    },
                    "approval_id": {
                        "type": "string",
                        "description": "Optional approval ID returned by Core for retrying a restricted-field or large-batch operation; not allowed with dry_run."
                    },
                    "candidate_set_id": {
                        "type": "string",
                        "description": "Candidate-reference mode: write back by candidate index in this session candidate set instead of asset_id items. Every item then needs index + patch (no asset_id/expected_metadata_revision/expected_version/revert_to/fields)."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-); same key and arguments return the recorded result."
                    },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Batch of 1-100 updates. Asset mode (no candidate_set_id): asset_id + expected_metadata_revision + exactly one of patch or revert_to. Candidate mode: index + patch. All items must use the same action (patch or revert_to).",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "index": { "type": "integer", "minimum": 0, "description": "Candidate mode only: 0-based candidate index; forbidden in asset mode." },
                                "asset_id": { "type": "string", "description": "Asset UUID; required in asset mode, forbidden in candidate mode." },
                                "expected_metadata_revision": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Required in asset mode: current metadata revision from get_assets; stale values return per-item stale_revision."
                                },
                                "expected_version": {
                                    "type": "string",
                                    "description": "Optional asset-mode precondition: current version ID; mismatch returns per-item stale_version."
                                },
                                "mode": {
                                    "type": "string",
                                    "enum": ["merge", "fill_missing"],
                                    "description": "Patch mode: merge (default, replace provided fields) or fill_missing (only fill currently empty metadata fields). Only allowed with patch."
                                },
                                "patch": {
                                    "type": "object",
                                    "description": "Metadata patch object; Core validates each item and returns per-item errors. Writable scalar strings: title, summary, description, category, series, notes. Writable string arrays: applicable_scenes, avoid_scenes (replace the whole list). Tag deltas: tags_add, tags_remove (string arrays). Relation deltas: relations_add, relations_remove (arrays of objects {kind, asset_id}; kind is variant_of, alternative_to or references; derived_from is reserved for save-as). Tags and relations can ONLY be changed through tags_add/tags_remove/relations_add/relations_remove: tags, relations and collections are not writable in patch (collections use update_collections). Unknown or read-only keys return per-item invalid_request with reason field_not_writable."
                                },
                                "revert_to": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Revert metadata to this historical revision; mutually exclusive with patch. All items in one request must use the same action."
                                },
                                "fields": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 10,
                                    "description": "Only allowed with revert_to: metadata fields to revert (1-10); omit to revert all tracked fields. Not allowed with patch.",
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Simulate the operations without writing; per-operation results show what would change."
                    },
                    "atomic": {
                        "type": "boolean",
                        "description": "Abort the whole batch with no changes if any operation fails."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-); same key and arguments return the recorded result."
                    },
                    "operations": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Batch of 1-100 collection operations; required/allowed fields depend strictly on op.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "op": {
                                    "type": "string",
                                    "enum": ["create", "rename", "delete", "add_members", "remove_members"],
                                    "description": "Operation: create requires name; rename requires collection_id plus name and/or description; delete requires collection_id; add_members/remove_members require collection_id and asset_ids."
                                },
                                "collection_id": { "type": "string", "description": "Collection UUID; required for rename/delete/add_members/remove_members, forbidden for create." },
                                "name": { "type": "string", "description": "Collection name (required for create, optional for rename)." },
                                "description": { "type": "string", "maxLength": 1024, "description": "Optional collection description (max 1024 chars)." },
                                "expected_revision": { "type": "integer", "minimum": 1, "description": "Optional precondition for rename/delete: current collection revision; stale values return stale_revision." },
                                "asset_ids": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 100,
                                    "description": "Asset UUIDs for add_members/remove_members (1-100).",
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Plan only: run assets.import.plan and return a draft with per-item previews; do not commit."
                    },
                    "root_id": {
                        "type": "string",
                        "description": "Authorized import root ID; mutually exclusive with upload_id; required with manifest unless using draft_id."
                    },
                    "upload_id": {
                        "type": "string",
                        "description": "One-time upload session ID used as the import source; mutually exclusive with root_id."
                    },
                    "manifest": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Import manifest object; Core validates each item (source, metadata, frame_structure, files, placement).",
                        "properties": {
                            "items": {
                                "type": "array",
                                "minItems": 1,
                                "maxItems": 100,
                                "description": "1-100 import entries; item fields and per-item validation follow the Core import manifest contract.",
                                "items": { "type": "object" }
                            }
                        },
                        "required": ["items"]
                    },
                    "preview_options": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Draft preview rendering options used by dry-run plans.",
                        "properties": {
                            "background": {
                                "type": "string",
                                "enum": ["checkerboard", "light", "dark"],
                                "description": "Draft preview backdrop."
                            },
                            "columns": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 16,
                                "description": "Draft contact sheet columns (1-16)."
                            }
                        }
                    },
                    "draft_id": {
                        "type": "string",
                        "description": "Draft commit mode: commit a previously planned draft; cannot be combined with root_id/upload_id/manifest/dry_run/preview_options."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-); same key and arguments return the same draft or job."
                    }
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
                    "asset_id": { "type": "string", "description": "Asset UUID to replace." },
                    "expected_version": { "type": "string", "description": "Current version ID precondition; stale values return stale_version with the current version." },
                    "root_id": { "type": "string", "description": "Authorized import root ID; provide exactly one of root_id or upload_id." },
                    "upload_id": { "type": "string", "description": "One-time upload session ID; provide exactly one of root_id or upload_id." },
                    "source": { "type": "string", "description": "Relative source path of the primary file inside root_id or upload_id." },
                    "files": {
                        "type": "array",
                        "description": "Optional additional files for the new version package.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "role": {
                                    "type": "string",
                                    "enum": ["attachment", "atlas_metadata", "texture", "skeleton", "other"],
                                    "description": "File role within the package."
                                },
                                "source": { "type": "string", "description": "Relative source path inside root_id or upload_id." },
                                "name": { "type": "string", "description": "Optional display/file name override." }
                            },
                            "required": ["role", "source"]
                        }
                    },
                    "frame_structure": {
                        "type": "object",
                        "description": "Optional replacement FrameStructureSpec validated by Core; cannot be combined with reuse_frame_structure=true."
                    },
                    "reuse_frame_structure": {
                        "type": "boolean",
                        "description": "Reuse the current frame structure after validating it against the new source; cannot be combined with frame_structure."
                    },
                    "dry_run": {
                        "type": "boolean",
                        "description": "Validate and return the replacement plan without creating a new version."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    }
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
                    "asset_id": { "type": "string", "description": "Asset UUID." },
                    "expected_version": { "type": "string", "description": "Current version ID precondition; stale values return stale_version." },
                    "frame_structure": {
                        "type": "object",
                        "description": "FrameStructureSpec validated by Core (mode/grid/empty_keys/sequences/frames, including FPS, durations, loop, pivot and empty frames). Any change creates a new immutable version."
                    },
                    "dry_run": {
                        "type": "boolean",
                        "description": "Return the validation plan and diff without creating a new version."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    }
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Simulate the moves without changing placements."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Batch of 1-100 moves; each item must carry asset_id and placement.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string", "description": "Asset UUID." },
                                "expected_version": { "type": "string", "description": "Optional version precondition; mismatch returns stale_version." },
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Simulate the trash moves without changing lifecycle; over-threshold batches report approval_required metadata."
                    },
                    "approval_id": {
                        "type": "string",
                        "description": "Optional approval ID returned by Core for retrying a batch that exceeded the delete threshold; not allowed with dry_run."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Batch of 1-100 assets to move to the trash.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string", "description": "Asset UUID." },
                                "expected_version": { "type": "string", "description": "Optional version precondition; mismatch returns stale_version." }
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
                    "dry_run": {
                        "type": "boolean",
                        "description": "Simulate restores without changing lifecycle."
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "description": "Batch of 1-100 trashed assets to restore; optional placement overrides the original path when occupied.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string", "description": "Asset UUID." },
                                "expected_version": { "type": "string", "description": "Optional version precondition; mismatch returns stale_version." },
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
                    "library": library_selector_schema(),
                    "target_dir": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Absolute destination parent directory outside the library and runtime; must exist, be writable, not be a symlink and not be a filesystem root."
                    },
                    "relative_dir": {
                        "type": "string",
                        "description": "Optional relative subdirectory under target_dir; defaults to shiori-export-<delivery_id>. The resolved target must not already exist."
                    },
                    "spec": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Export specification; mode defaults to frames. frames exports PNG frames, source_files exports original package files, timed_frames exports sampled timed-media frames and requires spec.timed.",
                        "properties": {
                            "mode": {
                                "type": "string",
                                "enum": ["frames", "source_files", "timed_frames"],
                                "description": "Export mode: frames (PNG frame/frame-strip delivery), source_files (original version files), or timed_frames (timed-media sampling)."
                            },
                            "format": {
                                "type": "string",
                                "enum": ["png"],
                                "description": "Output image format; only png is supported."
                            },
                            "selection": {
                                "type": "object",
                                "additionalProperties": false,
                                "description": "Frame selection for mode=frames; not used with source_files or timed_frames.",
                                "properties": {
                                    "scope": {
                                        "type": "string",
                                        "enum": ["sequence", "frames", "all"],
                                        "description": "Selection scope: sequence (one sequence), frames (explicit frame_keys), or all."
                                    },
                                    "sequence": { "type": "string", "description": "Sequence name used with scope=sequence." },
                                    "frame_keys": {
                                        "type": "array",
                                        "minItems": 1,
                                        "maxItems": 1024,
                                        "uniqueItems": true,
                                        "description": "Explicit frame keys used with scope=frames (1-1024 unique).",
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
                        "description": "Assets/versions to export (1-100); version_id defaults to the current version.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "asset_id": { "type": "string", "description": "Asset UUID." },
                                "version_id": { "type": "string", "description": "Optional explicit version UUID; defaults to the current version." }
                            },
                            "required": ["asset_id"]
                        }
                    },
                    "idempotency_key": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 128,
                        "description": "Replay-safe idempotency key (1-128 chars: A-Za-z0-9._:-)."
                    }
                },
                "required": ["target_dir", "items"]
            }),
        },
        ToolDef {
            name: "find_similar",
            description: "Find active assets or frames visually similar to a reference asset/frame, timed point or candidate-set item using the current visual index; preview returns per-card numbered previews (inline=true embeds one PNG block per card within budget and reports inline_preview_returned/inline_preview_omitted counts, with preview resource_link URIs readable via resources/read). filters.category matches exact trimmed authoritative metadata.category.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "library": library_selector_schema(),
                    "reference": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Reference to compare against; provide exactly one form: asset form (asset_id, optional version_id/sequence_name/frame_key/track_id/time_ms) or candidate form (candidate_set_id + index).",
                        "properties": {
                            "asset_id": { "type": "string", "description": "Reference asset UUID (asset form); forbidden with candidate_set_id." },
                            "version_id": { "type": "string", "description": "Optional reference version UUID." },
                            "sequence_name": { "type": "string", "description": "Optional sequence name for a frame-sequence reference." },
                            "frame_key": { "type": "string", "description": "Optional frame key within sequence_name." },
                            "track_id": { "type": "string", "minLength": 1, "description": "Optional timed-media video track ID for a temporal reference." },
                            "time_ms": { "type": "integer", "minimum": 0, "description": "Optional timestamp in milliseconds on track_id for a temporal reference." },
                            "candidate_set_id": { "type": "string", "description": "Candidate form: candidate-set ID; requires index and forbids asset/version/sequence/frame/track/time fields." },
                            "index": { "type": "integer", "minimum": 0, "description": "Candidate form: 0-based candidate index." }
                        }
                    },
                    "granularity": {
                        "type": "string",
                        "enum": ["asset", "frame"],
                        "description": "Result granularity: asset (default) or frame."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum results per page (1-50); use cursor to continue."
                    },
                    "filters": search_filters_schema(),
                    "preview": search_preview_schema(),
                    "exclude_same_asset": {
                        "type": "boolean",
                        "description": "Exclude results from the reference asset itself (default true); set false to include other frames/versions of the same asset."
                    },
                    "include_identical_sources": {
                        "type": "boolean",
                        "description": "Include results whose primary source content digest is identical to the reference (excluded by default)."
                    },
                    "cursor": {
                        "type": "string",
                        "description": "Opaque pagination cursor returned as next_cursor by a previous find_similar call with the same request."
                    }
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
                    "library": library_selector_schema(),
                    "action": {
                        "type": "string",
                        "enum": ["create", "get", "update", "delete", "list", "preview"],
                        "description": "Action to perform; allowed and required fields depend strictly on it. create/update/delete accept idempotency_key."
                    },
                    "candidate_set_id": { "type": "string", "description": "Candidate-set ID; required for get/update/delete/preview, forbidden for create/list." },
                    "name": { "type": "string", "description": "Optional set name for create/update." },
                    "capacity": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum candidate count (1-200) for create/update." },
                    "ttl_seconds": { "type": "integer", "minimum": 60, "maximum": 604800, "description": "Session-scoped expiry TTL in seconds (60-604800) for create/update." },
                    "items": {
                        "type": "array",
                        "description": "Ordered candidate references for create/update.",
                        "items": candidate_ref_schema()
                    },
                    "expected_revision": { "type": "integer", "minimum": 1, "description": "Update precondition: current candidate-set revision; stale values return stale_revision." },
                    "mode": { "type": "string", "enum": ["replace", "append"], "description": "Update item mode: replace (default, replace all items) or append." },
                    "include_assets": { "type": "boolean", "description": "Resolve and include asset summaries in get/list results." },
                    "index": { "type": "integer", "minimum": 0, "description": "Preview: 0-based candidate index." },
                    "kind": { "type": "string", "enum": ["frame", "contact_sheet", "filmstrip", "slot_overlay"], "description": "Preview: preview layout." },
                    "sequence": { "type": "string", "description": "Preview: optional sequence name." },
                    "frame_key": { "type": "string", "description": "Preview: frame key for kind=frame; mutually exclusive with frame_selector." },
                    "frame_selector": {
                        "type": "string",
                        "enum": ["representative"],
                        "description": "Preview: frame selection for kind=frame when frame_key is omitted (representative prefers the derived representative frame, then first non-empty frame, then f00/first). Mutually exclusive with frame_key."
                    },
                    "background": { "type": "string", "enum": ["checkerboard", "light", "dark"], "description": "Preview: backdrop." },
                    "columns": { "type": "integer", "minimum": 1, "maximum": 16, "description": "Preview: grid columns for contact_sheet (1-16)." },
                    "idempotency_key": { "type": "string", "minLength": 1, "maxLength": 128, "description": "Replay-safe idempotency key for create/update/delete (1-128 chars: A-Za-z0-9._:-)." }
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
                    "library": library_selector_schema(),
                    "job_id": { "type": "string", "description": "Job UUID to cancel or inspect." },
                    "reason": { "type": "string", "description": "Optional human-readable cancellation reason (max 512 chars)." }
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
                    "library": library_selector_schema(),
                    "asset_id": { "type": "string", "description": "Asset UUID." },
                    "fields": rights_fields_schema(),
                    "include_history": { "type": "boolean", "description": "Include revision history filtered to currently readable fields." }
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
                    "library": library_selector_schema(),
                    "action": {
                        "type": "string",
                        "enum": ["formats", "inspect", "units", "read_unit", "preview", "audition"],
                        "description": "Action to perform; allowed and required fields depend strictly on it. formats lists capabilities; inspect/units/read_unit/preview/audition require asset_id."
                    },
                    "asset_id": { "type": "string", "description": "Asset UUID; required for inspect/units/read_unit/preview/audition; not allowed for formats." },
                    "version_id": { "type": "string", "description": "Optional explicit version UUID; defaults to the current version." },
                    "include_units": { "type": "boolean", "description": "inspect: include a paginated content-unit list." },
                    "units_limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "inspect: units page size (1-200)." },
                    "units_cursor": { "type": "string", "description": "inspect: opaque units pagination cursor." },
                    "kind": { "type": "string", "minLength": 1, "description": "units: optional unit kind filter (e.g. text, markdown, page, model_*); preview: optional preview kind such as timed_timeline or model." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "units: page size (1-200); preview: document/sheet item limit (1-200)." },
                    "cursor": { "type": "string", "description": "units: opaque pagination cursor returned by a previous units page." },
                    "unit_id": { "type": "string", "description": "read_unit: required content unit ID; preview: optional unit filter." },
                    "offset": { "type": "integer", "minimum": 0, "description": "read_unit: 0-based character offset within the unit text." },
                    "max_chars": { "type": "integer", "minimum": 1, "maximum": 65536, "description": "read_unit/preview: maximum text characters to return (1-65536)." },
                    "page": { "type": "integer", "minimum": 1, "description": "preview: 1-based page number for paginated document previews." },
                    "time_ms": { "type": "integer", "minimum": 0, "description": "preview: optional sample/filter time in milliseconds for timed timeline or model previews." },
                    "track_id": { "type": "string", "minLength": 1, "description": "audition: optional audio track ID; defaults to the primary audio track." },
                    "start_ms": { "type": "integer", "minimum": 0, "description": "audition: required clip start in milliseconds." },
                    "end_ms": { "type": "integer", "minimum": 1, "description": "audition: clip end in milliseconds; mutually exclusive with duration_ms." },
                    "duration_ms": { "type": "integer", "minimum": 1, "description": "audition: clip duration in milliseconds; mutually exclusive with end_ms." },
                    "sample_rate_hz": { "type": "integer", "minimum": 8000, "maximum": 48000, "description": "audition: output WAV sample rate in Hz (8000-48000)." },
                    "channels": { "type": "integer", "minimum": 1, "maximum": 2, "description": "audition: output channel count (1 mono or 2 stereo)." },
                    "inline": { "type": "boolean", "description": "audition: include base64 WAV bytes in structuredContent.data_base64 (default true); false returns metadata and cache_key only." },
                    "selector": model_preview_selector_schema()
                },
                "required": ["action"]
            }),
        },
    ]
}
