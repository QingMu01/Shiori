//! MCP tool schemas (docs/contracts/mcp.md §3) and strict argument validation.

use serde_json::{Value, json};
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
            "asset_class": { "type": "string", "enum": ["static_image", "frame_sequence"] },
            "mime": { "type": "string" },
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
            "frame_structure_mode": { "type": "string", "enum": ["single", "grid", "explicit", "files"] },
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
            "series": { "type": "string" }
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
                    }
                },
                "required": ["items"]
            }),
        },
        ToolDef {
            name: "get_previews",
            description: "Generate a numbered frame, contact sheet, filmstrip or slot overlay preview for a version.",
            min_tier: CapabilityTier::ReadOnly,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "asset_id": { "type": "string" },
                    "version_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["frame", "contact_sheet", "filmstrip", "slot_overlay"] },
                    "sequence": { "type": "string" },
                    "frame_key": { "type": "string" },
                    "background": { "type": "string", "enum": ["checkerboard", "light", "dark"] },
                    "columns": { "type": "integer", "minimum": 1, "maximum": 16 }
                },
                "required": ["asset_id", "kind"]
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
                    "file_role": { "type": "string", "enum": ["primary", "attachment", "atlas_metadata", "texture", "skeleton", "other"] },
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
                                "fps", "loop", "tags", "series", "collection", "completeness"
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
                            },
                            "required": ["asset_id", "expected_metadata_revision"]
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
            description: "Submit an asynchronous controlled export of selected versions or frames to an absolute destination directory outside the library and runtime; returns a job, delivery id and target path.",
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
                            "mode": { "type": "string", "enum": ["frames", "source_files"] },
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
                            }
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
    ]
}

pub fn tool_schema(name: &str) -> Option<Value> {
    tool_defs()
        .into_iter()
        .find(|definition| definition.name == name)
        .map(|definition| definition.input_schema)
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

fn validate_update_metadata(arguments: &Value) -> Result<(), ApiError> {
    validate_idempotency_key(arguments)?;
    let Some(items) = arguments.get("items").and_then(Value::as_array) else {
        return Ok(());
    };
    let mut action: Option<&str> = None;
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            continue;
        };
        let prefix = format!("items[{index}]");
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
        "update_metadata" => validate_update_metadata(arguments),
        "update_collections" => validate_update_collections(arguments),
        "import_assets" => validate_import_assets(arguments),
        "replace_asset_content" => validate_replace_asset_content(arguments),
        "set_frame_structure"
        | "move_assets"
        | "delete_assets"
        | "restore_assets"
        | "export_assets" => validate_idempotency_key(arguments),
        _ => Ok(()),
    }
}
