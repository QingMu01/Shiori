//! Parameter shape helpers shared by method handlers.

use serde::de::DeserializeOwned;
use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

pub fn invalid_params(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
}

pub fn unknown_field(field: &str, context: &str) -> ApiError {
    invalid_params(format!("unknown field `{field}` in {context}"))
        .with_detail("field", field)
        .with_detail("reason", "unknown_field")
}

/// Rejects unknown keys before deserialization so `details.field` stays stable.
pub fn check_known_keys(params: &Value, allowed: &[&str], context: &str) -> Result<(), ApiError> {
    let object = params
        .as_object()
        .ok_or_else(|| invalid_params("params must be an object").with_detail("field", "params"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(unknown_field(key, context));
        }
    }
    Ok(())
}

pub fn deserialize<T: DeserializeOwned>(params: &Value) -> Result<T, ApiError> {
    serde_json::from_value::<T>(params.clone()).map_err(map_serde_error)
}

pub fn map_serde_error(error: serde_json::Error) -> ApiError {
    let message = error.to_string();
    if let Some(field) = extract_backticked(&message, "unknown field `").map(str::to_string) {
        return invalid_params(message)
            .with_detail("field", field)
            .with_detail("reason", "unknown_field");
    }
    if let Some(field) = extract_backticked(&message, "missing field `").map(str::to_string) {
        return invalid_params(message)
            .with_detail("field", field)
            .with_detail("reason", "missing_field");
    }
    if let Some(value) = extract_backticked(&message, "unknown variant `").map(str::to_string) {
        return invalid_params(message)
            .with_detail("value", value)
            .with_detail("reason", "invalid_value");
    }
    invalid_params(message).with_detail("reason", "invalid_params")
}

fn extract_backticked<'a>(message: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = message.split_once(prefix)?.1;
    let end = rest.find('`')?;
    Some(&rest[..end])
}

pub fn require_string<'a>(
    value: &'a Value,
    field: &str,
    allow_empty: bool,
) -> Result<&'a str, ApiError> {
    let Some(text) = value.as_str() else {
        return Err(invalid_params(format!("{field} must be a string"))
            .with_detail("field", field)
            .with_detail("reason", "invalid_type"));
    };
    if !allow_empty && text.is_empty() {
        return Err(invalid_params(format!("{field} must not be empty"))
            .with_detail("field", field)
            .with_detail("reason", "invalid_value"));
    }
    Ok(text)
}

pub fn optional_string<'a>(
    object: &'a serde_json::Map<String, Value>,
    field: &str,
    allow_empty: bool,
) -> Result<Option<&'a str>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => require_string(value, field, allow_empty).map(Some),
    }
}

pub fn optional_bool(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(invalid_params(format!("{field} must be a boolean"))
            .with_detail("field", field)
            .with_detail("reason", "invalid_type")),
    }
}

pub fn optional_u64(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => match value.as_u64() {
            Some(number) => Ok(Some(number)),
            None => Err(
                invalid_params(format!("{field} must be a non-negative integer"))
                    .with_detail("field", field)
                    .with_detail("reason", "invalid_type"),
            ),
        },
    }
}
