//! Authoritative metadata patch validation and merging.

use std::collections::BTreeSet;

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode, MetadataChange, MetadataFields};

pub const METADATA_FIELD_ORDER: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "applicable_scenes",
    "avoid_scenes",
    "notes",
    "tags",
];

const SCALAR_FIELDS: &[&str] = &[
    "title",
    "summary",
    "description",
    "category",
    "series",
    "notes",
];

const LIST_FIELDS: &[&str] = &["applicable_scenes", "avoid_scenes"];

#[derive(Debug, Clone, Default)]
pub struct ParsedPatch {
    pub title: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub series: Option<String>,
    pub applicable_scenes: Option<Vec<String>>,
    pub avoid_scenes: Option<Vec<String>>,
    pub notes: Option<String>,
    pub tags_add: Option<Vec<String>>,
    pub tags_remove: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct AppliedPatch {
    pub fields: MetadataFields,
    pub changes: Vec<MetadataChange>,
    pub changed_fields: Vec<String>,
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn char_len(value: &str) -> usize {
    value.chars().count()
}

fn check_scalar_length(field: &str, value: &str) -> Result<(), ApiError> {
    let limit = match field {
        "title" => 256,
        "summary" => 1024,
        "description" => 8192,
        _ => 1024,
    };
    if char_len(value) > limit {
        return Err(invalid(
            format!("{field} exceeds {limit} characters"),
            field,
            "too_long",
        ));
    }
    Ok(())
}

fn parse_string_field(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<String>, ApiError> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(text)) => {
            check_scalar_length(field, text)?;
            Ok(Some(text.clone()))
        }
        Some(_) => Err(invalid(
            format!("{field} must be a string"),
            field,
            "invalid_type",
        )),
    }
}

fn parse_string_list(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<String>>, ApiError> {
    let Some(value) = object.get(field) else {
        return Ok(None);
    };
    let Value::Array(items) = value else {
        return Err(invalid(
            format!("{field} must be an array of strings"),
            field,
            "invalid_type",
        ));
    };
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(text) = item else {
            return Err(invalid(
                format!("{field} must be an array of strings"),
                field,
                "invalid_type",
            ));
        };
        result.push(text.clone());
    }
    Ok(Some(result))
}

fn parse_tags(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<String>>, ApiError> {
    let Some(raw) = parse_string_list(object, field)? else {
        return Ok(None);
    };
    if raw.len() > 64 {
        return Err(invalid(
            "tags list may contain at most 64 entries",
            "tags",
            "too_long",
        ));
    }
    let mut result = Vec::with_capacity(raw.len());
    for tag in raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return Err(invalid(
                "tags must not be empty after trimming",
                "tags",
                "invalid_value",
            ));
        }
        if char_len(trimmed) > 64 {
            return Err(invalid("tag exceeds 64 characters", "tags", "too_long"));
        }
        result.push(trimmed.to_string());
    }
    Ok(Some(result))
}

/// Parses and type/length-checks a raw `MetadataPatch` object before any
/// state is read or written.
pub fn parse_patch(raw: &Value) -> Result<ParsedPatch, ApiError> {
    let Some(object) = raw.as_object() else {
        return Err(invalid(
            "metadata patch must be an object",
            "patch",
            "invalid_type",
        ));
    };
    for key in object.keys() {
        let known = SCALAR_FIELDS.contains(&key.as_str())
            || LIST_FIELDS.contains(&key.as_str())
            || key == "tags_add"
            || key == "tags_remove";
        if !known {
            return Err(invalid(
                format!("unknown field `{key}` in metadata patch"),
                key,
                "field_not_writable",
            ));
        }
    }

    let patch = ParsedPatch {
        title: parse_string_field(object, "title")?,
        summary: parse_string_field(object, "summary")?,
        description: parse_string_field(object, "description")?,
        category: parse_string_field(object, "category")?,
        series: parse_string_field(object, "series")?,
        notes: parse_string_field(object, "notes")?,
        applicable_scenes: parse_string_list(object, "applicable_scenes")?,
        avoid_scenes: parse_string_list(object, "avoid_scenes")?,
        tags_add: parse_tags(object, "tags_add")?,
        tags_remove: parse_tags(object, "tags_remove")?,
    };

    for field in LIST_FIELDS {
        if let Some(list) = patch_list(&patch, field) {
            if list.len() > 64 {
                return Err(invalid(
                    format!("{field} may contain at most 64 entries"),
                    field,
                    "too_long",
                ));
            }
            for item in list {
                if char_len(item) > 1024 {
                    return Err(invalid(
                        format!("{field} entries must not exceed 1024 characters"),
                        field,
                        "too_long",
                    ));
                }
            }
        }
    }

    if let (Some(add), Some(remove)) = (&patch.tags_add, &patch.tags_remove) {
        let remove_set: BTreeSet<&str> = remove.iter().map(String::as_str).collect();
        if add.iter().any(|tag| remove_set.contains(tag.as_str())) {
            return Err(invalid(
                "a tag cannot be added and removed in the same patch",
                "tags",
                "tag_conflict",
            ));
        }
    }
    Ok(patch)
}

fn patch_list<'a>(patch: &'a ParsedPatch, field: &str) -> Option<&'a Vec<String>> {
    match field {
        "applicable_scenes" => patch.applicable_scenes.as_ref(),
        "avoid_scenes" => patch.avoid_scenes.as_ref(),
        _ => None,
    }
}

/// Applies a parsed patch to current metadata, returning only actual changes.
pub fn apply_patch(
    current: &MetadataFields,
    patch: &ParsedPatch,
) -> Result<AppliedPatch, ApiError> {
    let mut next = current.clone();
    if let Some(value) = &patch.title {
        next.title = Some(value.clone());
    }
    if let Some(value) = &patch.summary {
        next.summary = Some(value.clone());
    }
    if let Some(value) = &patch.description {
        next.description = Some(value.clone());
    }
    if let Some(value) = &patch.category {
        next.category = Some(value.clone());
    }
    if let Some(value) = &patch.series {
        next.series = Some(value.clone());
    }
    if let Some(value) = &patch.applicable_scenes {
        next.applicable_scenes = value.clone();
    }
    if let Some(value) = &patch.avoid_scenes {
        next.avoid_scenes = value.clone();
    }
    if let Some(value) = &patch.notes {
        next.notes = Some(value.clone());
    }
    if patch.tags_add.is_some() || patch.tags_remove.is_some() {
        let mut tags: Vec<String> = current
            .tags
            .iter()
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect();
        if let Some(remove) = &patch.tags_remove {
            let remove_set: BTreeSet<&str> = remove.iter().map(String::as_str).collect();
            tags.retain(|tag| !remove_set.contains(tag.as_str()));
        }
        if let Some(add) = &patch.tags_add {
            for tag in add {
                if !tags.iter().any(|existing| existing == tag) {
                    tags.push(tag.clone());
                }
            }
        }
        if tags.len() > 64 {
            return Err(invalid(
                "tags list may contain at most 64 entries",
                "tags",
                "too_long",
            ));
        }
        next.tags = tags;
    }

    let mut changes = Vec::new();
    let mut changed_fields = Vec::new();
    for field in METADATA_FIELD_ORDER {
        let before = field_value_json(current, field);
        let after = field_value_json(&next, field);
        if before != after {
            changes.push(MetadataChange {
                field: (*field).to_string(),
                before: before.unwrap_or(Value::Null),
                after: after.unwrap_or(Value::Null),
            });
            changed_fields.push((*field).to_string());
        }
    }
    Ok(AppliedPatch {
        fields: next,
        changes,
        changed_fields,
    })
}

/// Serializes a metadata field for history/change entries; absent and empty
/// list values become `null`.
pub fn field_value_json(fields: &MetadataFields, field: &str) -> Option<Value> {
    match field {
        "title" => fields.title.clone().map(Value::String),
        "summary" => fields.summary.clone().map(Value::String),
        "description" => fields.description.clone().map(Value::String),
        "category" => fields.category.clone().map(Value::String),
        "series" => fields.series.clone().map(Value::String),
        "applicable_scenes" => list_value(&fields.applicable_scenes),
        "avoid_scenes" => list_value(&fields.avoid_scenes),
        "notes" => fields.notes.clone().map(Value::String),
        "tags" => list_value(&fields.tags),
        _ => None,
    }
}

fn list_value(items: &[String]) -> Option<Value> {
    if items.is_empty() {
        None
    } else {
        Some(Value::Array(
            items.iter().cloned().map(Value::String).collect(),
        ))
    }
}

/// Builds the change list for revision 1 on import: every present field is
/// recorded with `before = null`.
pub fn initial_history_changes(fields: &MetadataFields) -> Vec<MetadataChange> {
    METADATA_FIELD_ORDER
        .iter()
        .filter_map(|field| {
            field_value_json(fields, field).map(|after| MetadataChange {
                field: (*field).to_string(),
                before: Value::Null,
                after,
            })
        })
        .collect()
}
