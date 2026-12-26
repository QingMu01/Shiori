//! Authoritative metadata patch validation and merging.
//!
//! This module is pure: it never touches the database. Callers load the
//! controlled vocabulary and pass it in as a [`TagNormalizer`].

pub mod collections;
pub mod commands;
pub mod controlled_terms;
pub mod field_policy;
pub mod tag_promotion;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, FieldSource, FieldSourceKind, MetadataChange, MetadataFields,
    RelationKind, RelationRef, ReviewStatus,
};

/// Fixed field order used by history entries, `changed_fields`, field
/// policies, revert and review.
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
    "relations",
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

/// Maximum number of entries in any list-valued descriptive field and in
/// each of `tags_add`/`tags_remove`/`relations_add`/`relations_remove`.
pub const MAX_LIST_ENTRIES: usize = 64;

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
    pub relations_add: Option<Vec<RelationRef>>,
    pub relations_remove: Option<Vec<RelationRef>>,
}

impl ParsedPatch {
    /// Fields the patch touches, in fixed field order.
    pub fn touched_fields(&self) -> Vec<&'static str> {
        METADATA_FIELD_ORDER
            .iter()
            .copied()
            .filter(|field| self.touches(field))
            .collect()
    }

    pub fn touches(&self, field: &str) -> bool {
        match field {
            "title" => self.title.is_some(),
            "summary" => self.summary.is_some(),
            "description" => self.description.is_some(),
            "category" => self.category.is_some(),
            "series" => self.series.is_some(),
            "applicable_scenes" => self.applicable_scenes.is_some(),
            "avoid_scenes" => self.avoid_scenes.is_some(),
            "notes" => self.notes.is_some(),
            "tags" => self.tags_add.is_some() || self.tags_remove.is_some(),
            "relations" => self.relations_add.is_some() || self.relations_remove.is_some(),
            _ => false,
        }
    }

    /// Copy of the patch without the keys of `field`.
    pub fn without_field(&self, field: &str) -> ParsedPatch {
        let mut patch = self.clone();
        match field {
            "title" => patch.title = None,
            "summary" => patch.summary = None,
            "description" => patch.description = None,
            "category" => patch.category = None,
            "series" => patch.series = None,
            "applicable_scenes" => patch.applicable_scenes = None,
            "avoid_scenes" => patch.avoid_scenes = None,
            "notes" => patch.notes = None,
            "tags" => {
                patch.tags_add = None;
                patch.tags_remove = None;
            }
            "relations" => {
                patch.relations_add = None;
                patch.relations_remove = None;
            }
            _ => {}
        }
        patch
    }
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
    if raw.len() > MAX_LIST_ENTRIES {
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

fn parse_relations(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<RelationRef>>, ApiError> {
    let Some(raw) = object.get(field) else {
        return Ok(None);
    };
    let Value::Array(items) = raw else {
        return Err(invalid(
            format!("{field} must be an array of relations"),
            field,
            "invalid_type",
        ));
    };
    if items.len() > MAX_LIST_ENTRIES {
        return Err(invalid(
            "relations list may contain at most 64 entries",
            "relations",
            "too_long",
        ));
    }
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let relation: RelationRef = serde_json::from_value(item.clone()).map_err(|error| {
            invalid(
                format!("{field} entries must be objects with kind and asset_id: {error}"),
                field,
                "invalid_type",
            )
        })?;
        if !writable_relation_kind(relation.kind) {
            return Err(invalid(
                format!(
                    "relation kind `{}` cannot be written through update_metadata",
                    relation.kind.as_str()
                ),
                "relations",
                "invalid_relation_kind",
            ));
        }
        if relation.asset_id.trim().is_empty() {
            return Err(invalid(
                "relation asset_id must not be empty",
                field,
                "invalid_value",
            ));
        }
        result.push(relation);
    }
    Ok(Some(result))
}

/// `derived_from` is reserved for the save-as command; everything else that
/// the DTO cannot name is rejected as well.
pub fn writable_relation_kind(kind: RelationKind) -> bool {
    matches!(
        kind,
        RelationKind::VariantOf | RelationKind::AlternativeTo | RelationKind::References
    )
}

/// Points common metadata patch misuses at the delta keys Core accepts while
/// keeping the stable `field_not_writable` reason.
fn patch_field_error(key: &str) -> ApiError {
    let message = match key {
        "tags" => "field `tags` is not writable in metadata patch; use `tags_add` and `tags_remove` with string arrays to add or remove tags".to_string(),
        "relations" => "field `relations` is not writable in metadata patch; use `relations_add` and `relations_remove` with `{kind, asset_id}` objects (kind: variant_of, alternative_to, references)".to_string(),
        "collections" => "field `collections` is not writable in metadata patch; collection membership is changed with `collections.update`".to_string(),
        _ => format!("unknown field `{key}` in metadata patch"),
    };
    invalid(message, key, "field_not_writable")
}

/// Parses and type/length-checks a raw `MetadataPatch` object before any
/// state is read or written. Tags are trimmed here and normalized later,
/// once the caller holds the controlled vocabulary.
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
            || key == "tags_remove"
            || key == "relations_add"
            || key == "relations_remove";
        if !known {
            return Err(patch_field_error(key));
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
        relations_add: parse_relations(object, "relations_add")?,
        relations_remove: parse_relations(object, "relations_remove")?,
    };

    for field in LIST_FIELDS {
        if let Some(list) = patch_list(&patch, field) {
            if list.len() > MAX_LIST_ENTRIES {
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
    Ok(patch)
}

/// Rejects relations that point back at the patched asset itself.
pub fn check_self_relations(patch: &ParsedPatch, asset_id: &str) -> Result<(), ApiError> {
    let points_to_self = |relations: &Option<Vec<RelationRef>>| {
        relations
            .as_ref()
            .is_some_and(|list| list.iter().any(|relation| relation.asset_id == asset_id))
    };
    if points_to_self(&patch.relations_add) || points_to_self(&patch.relations_remove) {
        return Err(invalid(
            "an asset cannot be related to itself",
            "relations",
            "self_relation",
        ));
    }
    Ok(())
}

/// Normalizes tags against the controlled vocabulary and rejects a tag that
/// is both added and removed after normalization.
pub fn resolve_patch(patch: &ParsedPatch, tags: &TagNormalizer) -> Result<ParsedPatch, ApiError> {
    let mut resolved = patch.clone();
    if let Some(add) = &patch.tags_add {
        resolved.tags_add = Some(tags.normalize_all(add));
    }
    if let Some(remove) = &patch.tags_remove {
        resolved.tags_remove = Some(tags.normalize_all(remove));
    }
    if let (Some(add), Some(remove)) = (&resolved.tags_add, &resolved.tags_remove) {
        let remove_set: BTreeSet<&str> = remove.iter().map(String::as_str).collect();
        if add.iter().any(|tag| remove_set.contains(tag.as_str())) {
            return Err(invalid(
                "a tag cannot be added and removed in the same patch",
                "tags",
                "tag_conflict",
            ));
        }
    }
    Ok(resolved)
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
        if tags.len() > MAX_LIST_ENTRIES {
            return Err(invalid(
                "tags list may contain at most 64 entries",
                "tags",
                "too_long",
            ));
        }
        next.tags = tags;
    }
    if patch.relations_add.is_some() || patch.relations_remove.is_some() {
        let mut relations: Vec<RelationRef> = current.relations.clone();
        sort_relations(&mut relations);
        if let Some(remove) = &patch.relations_remove {
            relations.retain(|relation| !contains_relation(remove, relation));
        }
        if let Some(add) = &patch.relations_add {
            for relation in add {
                if !contains_relation(&relations, relation) {
                    relations.push(relation.clone());
                }
            }
        }
        if relations.len() > MAX_LIST_ENTRIES {
            return Err(invalid(
                "relations list may contain at most 64 entries",
                "relations",
                "too_long",
            ));
        }
        sort_relations(&mut relations);
        next.relations = relations;
    }

    diff_fields(current, &next)
}

fn contains_relation(relations: &[RelationRef], needle: &RelationRef) -> bool {
    relations
        .iter()
        .any(|relation| relation.kind == needle.kind && relation.asset_id == needle.asset_id)
}

/// Sorts by kind name then target id and drops duplicates, the order every
/// reader of `relations` relies on.
pub fn sort_relations(relations: &mut Vec<RelationRef>) {
    relations.sort_by(|left, right| {
        left.kind
            .as_str()
            .cmp(right.kind.as_str())
            .then_with(|| left.asset_id.cmp(&right.asset_id))
    });
    relations.dedup_by(|probe, kept| probe.kind == kept.kind && probe.asset_id == kept.asset_id);
}

/// Lists the fields whose value differs between `current` and `next`, in
/// fixed field order, with their before/after change entries.
pub fn diff_fields(
    current: &MetadataFields,
    next: &MetadataFields,
) -> Result<AppliedPatch, ApiError> {
    let mut changes = Vec::new();
    let mut changed_fields = Vec::new();
    for field in METADATA_FIELD_ORDER {
        let before = field_value_json(current, field);
        let after = field_value_json(next, field);
        if before != after {
            changes.push(MetadataChange {
                field: (*field).to_string(),
                before: before.unwrap_or(Value::Null),
                after: after.unwrap_or(Value::Null),
            });
            changed_fields.push((*field).to_string());
        }
    }
    // Collection membership is maintained by `collections.update` rather than
    // metadata patches; it still enters the same revision history.
    let before = field_value_json(current, "collections");
    let after = field_value_json(next, "collections");
    if before != after {
        changes.push(MetadataChange {
            field: "collections".to_string(),
            before: before.unwrap_or(Value::Null),
            after: after.unwrap_or(Value::Null),
        });
        changed_fields.push("collections".to_string());
    }
    Ok(AppliedPatch {
        fields: next.clone(),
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
        "relations" => {
            if fields.relations.is_empty() {
                None
            } else {
                serde_json::to_value(&fields.relations).ok()
            }
        }
        "collections" => list_value(&fields.collections),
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

/// Writes one field of `fields` from a history value (`null` restores
/// "missing"). Returns `false` for names that carry no descriptive value.
pub fn set_field_from_json(fields: &mut MetadataFields, field: &str, value: &Value) -> bool {
    let scalar = || -> Option<String> { value.as_str().map(str::to_string) };
    let string_list = || -> Vec<String> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    match field {
        "title" => fields.title = scalar(),
        "summary" => fields.summary = scalar(),
        "description" => fields.description = scalar(),
        "category" => fields.category = scalar(),
        "series" => fields.series = scalar(),
        "applicable_scenes" => fields.applicable_scenes = string_list(),
        "avoid_scenes" => fields.avoid_scenes = string_list(),
        "notes" => fields.notes = scalar(),
        "tags" => fields.tags = string_list(),
        "relations" => {
            fields.relations = value
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| serde_json::from_value::<RelationRef>(item.clone()).ok())
                        .collect()
                })
                .unwrap_or_default();
            sort_relations(&mut fields.relations);
        }
        "collections" => fields.collections = string_list(),
        _ => return false,
    }
    true
}

/// Whether an authoritative field counts as missing: absent, blank or an
/// empty (or all-blank) list.
pub fn field_missing(fields: &MetadataFields, field: &str) -> bool {
    let scalar_missing =
        |value: &Option<String>| value.as_deref().is_none_or(|text| text.trim().is_empty());
    let list_missing = |items: &[String]| items.iter().all(|item| item.trim().is_empty());
    match field {
        "title" => scalar_missing(&fields.title),
        "summary" => scalar_missing(&fields.summary),
        "description" => scalar_missing(&fields.description),
        "category" => scalar_missing(&fields.category),
        "series" => scalar_missing(&fields.series),
        "applicable_scenes" => list_missing(&fields.applicable_scenes),
        "avoid_scenes" => list_missing(&fields.avoid_scenes),
        "notes" => scalar_missing(&fields.notes),
        "tags" => list_missing(&fields.tags),
        "relations" => fields.relations.is_empty(),
        "collections" => fields.collections.is_empty(),
        _ => true,
    }
}

/// Review state a freshly written value starts with: AI sessions and
/// automation produce `unreviewed`, everyone else `accepted`.
pub fn default_review_status(kind: FieldSourceKind) -> ReviewStatus {
    match kind {
        FieldSourceKind::Ai => ReviewStatus::Unreviewed,
        _ => ReviewStatus::Accepted,
    }
}

/// Fills the review state of rows written before review tracking existed.
pub fn with_default_review_status(mut source: FieldSource) -> FieldSource {
    if source.review_status.is_none() {
        source.review_status = Some(default_review_status(source.kind));
    }
    source
}

/// Alias-to-canonical map of the controlled vocabulary. Lookup is exact on
/// the trimmed string and insensitive to ASCII case only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagNormalizer {
    aliases: BTreeMap<String, String>,
    canonical: BTreeSet<String>,
}

impl TagNormalizer {
    /// Builds the map from `(canonical, aliases)` pairs. When the same alias
    /// is listed under two terms the term sorting first wins, so the result
    /// never depends on input order.
    pub fn from_terms<'a>(terms: impl IntoIterator<Item = (&'a str, &'a [String])>) -> Self {
        let mut sorted: Vec<(&str, &[String])> = terms.into_iter().collect();
        sorted.sort_by(|left, right| left.0.cmp(right.0));
        let mut aliases = BTreeMap::new();
        let mut canonical = BTreeSet::new();
        for (name, list) in sorted {
            canonical.insert(name.to_string());
            aliases
                .entry(name.trim().to_ascii_lowercase())
                .or_insert_with(|| name.to_string());
            for alias in list {
                let key = alias.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    aliases.entry(key).or_insert_with(|| name.to_string());
                }
            }
        }
        Self { aliases, canonical }
    }

    /// Trims `tag` and replaces it with the canonical name when it equals a
    /// controlled alias; anything else is returned trimmed but unchanged.
    pub fn normalize(&self, tag: &str) -> String {
        let trimmed = tag.trim();
        match self.aliases.get(&trimmed.to_ascii_lowercase()) {
            Some(canonical) => canonical.clone(),
            None => trimmed.to_string(),
        }
    }

    pub fn normalize_all(&self, tags: &[String]) -> Vec<String> {
        tags.iter().map(|tag| self.normalize(tag)).collect()
    }

    /// Whether the normalized form of `tag` is a canonical controlled name.
    pub fn is_controlled(&self, tag: &str) -> bool {
        let normalized = self.normalize(tag);
        self.canonical.contains(&normalized)
    }
}

/// Validates an explicitly chosen merge value for one descriptive field and
/// returns its canonical JSON form (`None` means the field is cleared). Scalar
/// fields accept a string or `null`, list fields an array of strings or
/// `null`, and `relations` an array of writable relation refs or `null`.
pub fn normalize_field_value(
    field: &str,
    value: &Value,
    tags: &TagNormalizer,
    asset_id: &str,
) -> Result<Option<Value>, ApiError> {
    if !METADATA_FIELD_ORDER.contains(&field) {
        return Err(invalid(
            format!("unknown field `{field}`"),
            field,
            "unknown_field",
        ));
    }
    if value.is_null() {
        return Ok(None);
    }
    if SCALAR_FIELDS.contains(&field) {
        let Some(text) = value.as_str() else {
            return Err(invalid(
                format!("{field} must be a string or null"),
                field,
                "invalid_type",
            ));
        };
        check_scalar_length(field, text)?;
        return Ok(Some(Value::String(text.to_string())));
    }
    if LIST_FIELDS.contains(&field) {
        let Some(items) = value.as_array() else {
            return Err(invalid(
                format!("{field} must be an array of strings or null"),
                field,
                "invalid_type",
            ));
        };
        if items.len() > MAX_LIST_ENTRIES {
            return Err(invalid(
                format!("{field} may contain at most 64 entries"),
                field,
                "too_long",
            ));
        }
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.as_str() else {
                return Err(invalid(
                    format!("{field} must be an array of strings or null"),
                    field,
                    "invalid_type",
                ));
            };
            if char_len(text) > 1024 {
                return Err(invalid(
                    format!("{field} entries must not exceed 1024 characters"),
                    field,
                    "too_long",
                ));
            }
            result.push(text.to_string());
        }
        if result.is_empty() {
            return Ok(None);
        }
        return Ok(Some(Value::Array(
            result.into_iter().map(Value::String).collect(),
        )));
    }
    if field == "tags" {
        let Some(items) = value.as_array() else {
            return Err(invalid(
                "tags must be an array of strings or null",
                "tags",
                "invalid_type",
            ));
        };
        if items.len() > MAX_LIST_ENTRIES {
            return Err(invalid(
                "tags list may contain at most 64 entries",
                "tags",
                "too_long",
            ));
        }
        let mut result: Vec<String> = Vec::with_capacity(items.len());
        for item in items {
            let Some(text) = item.as_str() else {
                return Err(invalid(
                    "tags must be an array of strings or null",
                    "tags",
                    "invalid_type",
                ));
            };
            let trimmed = text.trim();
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
            let normalized = tags.normalize(trimmed);
            if !result.iter().any(|existing| existing == &normalized) {
                result.push(normalized);
            }
        }
        if result.is_empty() {
            return Ok(None);
        }
        return Ok(Some(Value::Array(
            result.into_iter().map(Value::String).collect(),
        )));
    }
    // Relations.
    let Some(items) = value.as_array() else {
        return Err(invalid(
            "relations must be an array of relations or null",
            "relations",
            "invalid_type",
        ));
    };
    if items.len() > MAX_LIST_ENTRIES {
        return Err(invalid(
            "relations list may contain at most 64 entries",
            "relations",
            "too_long",
        ));
    }
    let mut relations: Vec<RelationRef> = Vec::with_capacity(items.len());
    for item in items {
        let relation: RelationRef = serde_json::from_value(item.clone()).map_err(|error| {
            invalid(
                format!("relations entries must be objects with kind and asset_id: {error}"),
                "relations",
                "invalid_type",
            )
        })?;
        if !writable_relation_kind(relation.kind) {
            return Err(invalid(
                format!(
                    "relation kind `{}` cannot be written through merge_metadata",
                    relation.kind.as_str()
                ),
                "relations",
                "invalid_relation_kind",
            ));
        }
        if relation.asset_id.trim().is_empty() {
            return Err(invalid(
                "relation asset_id must not be empty",
                "relations",
                "invalid_value",
            ));
        }
        if relation.asset_id == asset_id {
            return Err(invalid(
                "an asset cannot be related to itself",
                "relations",
                "self_relation",
            ));
        }
        relations.push(relation);
    }
    sort_relations(&mut relations);
    if relations.is_empty() {
        return Ok(None);
    }
    let encoded = serde_json::to_value(&relations)
        .map_err(|error| ApiError::new(ErrorCode::Internal, error.to_string()))?;
    Ok(Some(encoded))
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
