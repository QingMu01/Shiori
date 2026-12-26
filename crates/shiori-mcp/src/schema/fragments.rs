//! JSON-schema fragments shared by several tool input schemas.

use serde_json::{Value, json};

pub(super) fn search_filters_schema() -> Value {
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

pub(super) fn rights_fields_schema() -> Value {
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

pub(super) fn placement_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": { "path": { "type": "string" } },
        "required": ["path"]
    })
}

pub(super) fn candidate_ref_schema() -> Value {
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

pub(super) fn search_preview_schema() -> Value {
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

pub(super) fn model_preview_selector_schema() -> Value {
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

pub(super) fn timed_sampling_spec_schema() -> Value {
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

pub(super) fn timed_preview_schema() -> Value {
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
