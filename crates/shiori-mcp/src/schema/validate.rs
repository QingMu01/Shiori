//! Generic argument validation: recursive value checks against a tool's
//! input schema, the idempotency-key rule and the per-tool dispatch.

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

use super::tool_schema;
use super::validate_tools::{
    validate_find_similar, validate_get_assets, validate_get_previews, validate_import_assets,
    validate_inspect_content, validate_manage_candidates, validate_replace_asset_content,
    validate_update_collections, validate_update_metadata,
};

pub(super) fn invalid(message: String, field: &str, reason: &str) -> ApiError {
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

pub(super) fn validate_idempotency_key(arguments: &Value) -> Result<(), ApiError> {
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

pub(super) fn require_field(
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

pub(super) fn forbid_field(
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
