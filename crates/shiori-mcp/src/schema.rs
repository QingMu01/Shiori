//! MCP tool schemas (docs/contracts/mcp.md §3) and strict argument validation.

use serde_json::{Value, json};
use shiori_api::{ApiError, ErrorCode};

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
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
                        "applicable_scenes", "avoid_scenes", "notes", "tags"
                    ]
                }
            },
            "tags": { "type": "array", "items": { "type": "string" } }
        }
    })
}

pub fn tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "search_assets",
            description: "Search active assets by query and structured facts; optionally return numbered previews.",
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
                                "fps", "loop", "tags"
                            ]
                        }
                    }
                }
            }),
        },
        ToolDef {
            name: "get_job",
            description: "Read status and result of an import or other background job visible to this session.",
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "job_id": { "type": "string" }
                },
                "required": ["job_id"]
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
    validate_value(&schema, arguments, "")
}
