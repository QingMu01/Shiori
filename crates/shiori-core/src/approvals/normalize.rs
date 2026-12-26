//! Strict normalization of the command parameters an approval binds.

use serde_json::{Map, Value, json};
use shiori_api::{ApiError, MetadataUpdateMode};

use super::invalid;
use crate::metadata::ParsedPatch;

// ---------------------------------------------------------------------------
// Normalization helpers
// ---------------------------------------------------------------------------
pub(crate) fn normalized_update_item_value(
    asset_id: &str,
    expected_revision: u64,
    expected_version: Option<&str>,
    mode: MetadataUpdateMode,
    patch: &Value,
) -> Value {
    let mut object = Map::new();
    object.insert("asset_id".to_string(), Value::String(asset_id.to_string()));
    object.insert(
        "expected_metadata_revision".to_string(),
        Value::from(expected_revision),
    );
    if let Some(version) = expected_version {
        object.insert(
            "expected_version".to_string(),
            Value::String(version.to_string()),
        );
    }
    object.insert(
        "mode".to_string(),
        Value::String(
            match mode {
                MetadataUpdateMode::Merge => "merge",
                MetadataUpdateMode::FillMissing => "fill_missing",
            }
            .to_string(),
        ),
    );
    object.insert("patch".to_string(), patch.clone());
    Value::Object(object)
}

pub(crate) fn normalized_revert_item_value(
    asset_id: &str,
    expected_revision: u64,
    to_revision: u64,
    fields: Option<&[String]>,
) -> Value {
    let mut object = Map::new();
    object.insert("asset_id".to_string(), Value::String(asset_id.to_string()));
    object.insert(
        "expected_metadata_revision".to_string(),
        Value::from(expected_revision),
    );
    object.insert("to_revision".to_string(), Value::from(to_revision));
    if let Some(fields) = fields {
        object.insert(
            "fields".to_string(),
            Value::Array(
                fields
                    .iter()
                    .map(|field| Value::String(field.clone()))
                    .collect(),
            ),
        );
    }
    Value::Object(object)
}

pub(crate) fn normalized_update_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let expected_version = item.get("expected_version").and_then(Value::as_str);
        let mode = match item.get("mode").and_then(Value::as_str) {
            Some("fill_missing") => MetadataUpdateMode::FillMissing,
            _ => MetadataUpdateMode::Merge,
        };
        let patch = item.get("patch").cloned().unwrap_or(Value::Null);
        normalized_items.push(normalized_update_item_value(
            asset_id,
            expected_revision,
            expected_version,
            mode,
            &patch,
        ));
    }
    Ok(json!({ "items": normalized_items }))
}

pub(crate) fn normalized_revert_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let asset_id = item
            .get("asset_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_revision = item
            .get("expected_metadata_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let to_revision = item
            .get("to_revision")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let fields = match item.get("fields") {
            None => None,
            Some(raw_fields) => match crate::metadata::commands::parse_field_names(raw_fields) {
                Ok(fields) => Some(fields),
                Err(_) => Some(
                    raw_fields
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                ),
            },
        };
        normalized_items.push(normalized_revert_item_value(
            asset_id,
            expected_revision,
            to_revision,
            fields.as_deref(),
        ));
    }
    Ok(json!({ "items": normalized_items }))
}

pub(crate) fn normalized_trash_command_params(values: &Value) -> Result<Value, ApiError> {
    let items = values
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut normalized_items = Vec::with_capacity(items.len());
    for raw in items {
        let Some(item) = raw.as_object() else {
            normalized_items.push(raw);
            continue;
        };
        let mut object = Map::new();
        if let Some(asset_id) = item.get("asset_id") {
            object.insert("asset_id".to_string(), asset_id.clone());
        }
        if let Some(expected_version) = item.get("expected_version") {
            object.insert("expected_version".to_string(), expected_version.clone());
        }
        normalized_items.push(Value::Object(object));
    }
    Ok(json!({ "items": normalized_items }))
}

pub(super) fn parse_field_string<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, ApiError> {
    let Some(value) = object.get(field) else {
        return Err(invalid(
            format!("missing field `{field}`"),
            field,
            "missing_field",
        ));
    };
    let Some(text) = value.as_str() else {
        return Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        ));
    };
    if text.is_empty() {
        return Err(invalid(
            format!("{field} must not be empty"),
            field,
            "invalid_value",
        ));
    }
    Ok(text)
}

fn parse_u64_field(object: &Map<String, Value>, field: &str) -> Result<u64, ApiError> {
    let Some(value) = object.get(field) else {
        return Err(invalid(
            format!("missing field `{field}`"),
            field,
            "missing_field",
        ));
    };
    value.as_u64().ok_or_else(|| {
        invalid(
            format!("{field} must be a non-negative integer"),
            field,
            "invalid_type",
        )
    })
}

pub(crate) struct NormalizedUpdateItem {
    pub normalized: Value,
    pub parsed_patch: ParsedPatch,
    pub asset_id: String,
    pub expected_revision: u64,
    pub expected_version: Option<String>,
}

pub(crate) fn normalize_update_item_strict(raw: &Value) -> Result<NormalizedUpdateItem, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "expected_metadata_revision" | "expected_version" | "mode" | "patch"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.update_metadata item",
            ));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_revision = parse_u64_field(object, "expected_metadata_revision")?;
    let expected_version = match object.get("expected_version") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "expected_version must be a string",
                        "expected_version",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    let mode = match object.get("mode") {
        None => MetadataUpdateMode::Merge,
        Some(Value::String(text)) if text == "merge" => MetadataUpdateMode::Merge,
        Some(Value::String(text)) if text == "fill_missing" => MetadataUpdateMode::FillMissing,
        Some(Value::String(_)) => {
            return Err(invalid(
                "mode must be merge or fill_missing",
                "mode",
                "invalid_value",
            ));
        }
        Some(_) => {
            return Err(invalid("mode must be a string", "mode", "invalid_type"));
        }
    };
    let Some(patch_raw) = object.get("patch") else {
        return Err(invalid("missing field `patch`", "patch", "missing_field"));
    };
    let parsed_patch = crate::metadata::parse_patch(patch_raw)?;
    crate::metadata::check_self_relations(&parsed_patch, &asset_id)?;
    let normalized = normalized_update_item_value(
        &asset_id,
        expected_revision,
        expected_version.as_deref(),
        mode,
        patch_raw,
    );
    Ok(NormalizedUpdateItem {
        normalized,
        parsed_patch,
        asset_id,
        expected_revision,
        expected_version,
    })
}

pub(crate) struct NormalizedRevertItem {
    pub normalized: Value,
    pub asset_id: String,
    pub expected_revision: u64,
    pub to_revision: u64,
    pub fields: Option<Vec<String>>,
}

pub(crate) fn normalize_revert_item_strict(raw: &Value) -> Result<NormalizedRevertItem, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id" | "expected_metadata_revision" | "to_revision" | "fields"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.revert_metadata item",
            ));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_revision = parse_u64_field(object, "expected_metadata_revision")?;
    let to_revision = parse_u64_field(object, "to_revision")?;
    let fields = match object.get("fields") {
        None => None,
        Some(raw_fields) => Some(crate::metadata::commands::parse_field_names(raw_fields)?),
    };
    let normalized =
        normalized_revert_item_value(&asset_id, expected_revision, to_revision, fields.as_deref());
    Ok(NormalizedRevertItem {
        normalized,
        asset_id,
        expected_revision,
        to_revision,
        fields,
    })
}

pub(crate) fn normalize_trash_item_strict(
    raw: &Value,
) -> Result<(String, Option<String>), ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid("item must be an object", "items", "invalid_type"));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "asset_id" | "expected_version") {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.trash item",
            ));
        }
    }
    let asset_id = parse_field_string(object, "asset_id")?.to_string();
    let expected_version = match object.get("expected_version") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    invalid(
                        "expected_version must be a string",
                        "expected_version",
                        "invalid_type",
                    )
                })?
                .to_string(),
        ),
    };
    Ok((asset_id, expected_version))
}

pub(super) fn parse_batch_items_values<'a>(
    object: &'a Map<String, Value>,
    context: &str,
) -> Result<&'a Vec<Value>, ApiError> {
    let Some(value) = object.get("items") else {
        return Err(invalid("missing field `items`", "items", "missing_field"));
    };
    let Some(items) = value.as_array() else {
        return Err(invalid("items must be an array", "items", "invalid_type"));
    };
    if items.is_empty() {
        return Err(invalid("items must not be empty", "items", "empty_batch"));
    }
    if items.len() > shiori_api::MAX_BATCH_ITEMS {
        return Err(invalid(
            format!("batch exceeds maximum item count in {context}"),
            "items",
            "batch_too_large",
        )
        .with_detail("max_items", shiori_api::MAX_BATCH_ITEMS));
    }
    Ok(items)
}

pub(crate) fn normalized_purge_params(items: &[(String, Option<String>)]) -> Value {
    let values: Vec<Value> = items
        .iter()
        .map(|(asset_id, expected_version)| {
            let mut object = Map::new();
            object.insert("asset_id".to_string(), Value::String(asset_id.clone()));
            if let Some(version) = expected_version {
                object.insert(
                    "expected_version".to_string(),
                    Value::String(version.clone()),
                );
            }
            Value::Object(object)
        })
        .collect();
    json!({ "items": values })
}

pub(crate) fn normalized_trash_items(items: &[(String, Option<String>)]) -> Value {
    normalized_purge_params(items)
}
