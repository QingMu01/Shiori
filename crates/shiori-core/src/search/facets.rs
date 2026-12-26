//! `facets.list` computation over the current candidate set.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, FacetField, FacetValue, FacetValueType, FacetsListResult,
    FrameStructureMode, RightsField, RightsStatus, SearchFilters,
};

use super::cards::facts_for;
use super::filter_match::{FilterOutcome, evaluate_filters, metadata_field_missing};
use super::filter_parse::parse_filters;
use super::invalid;
use super::lexical::normalize_text;
use super::scope::{
    apply_access_to_snapshot, field_out_of_scope, validate_search_filters_for_access,
};
use super::snapshot::{AliasGroup, Candidate, load_snapshot_for_facets};
use crate::access::AccessScope;
use crate::assets;
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

const FACET_FIELD_NAMES: &[&str] = &[
    "asset_class",
    "mime",
    "format_id",
    "format_subtype",
    "model_family",
    "model_action",
    "model_skin",
    "model_expression",
    "model_material",
    "model_motion_group",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
    "series",
    "category",
    "collection",
    "completeness",
    "rights_status",
    "rights_review_status",
    "rights_license_scope",
    "rights_responsible_party",
];

const DEFAULT_FACET_FIELDS: &[&str] = &[
    "asset_class",
    "mime",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
    "series",
    "collection",
];

const COMPLETENESS_FIELD_ORDER: &[&str] = &[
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
    "collections",
];

struct ParsedFacets {
    filters: SearchFilters,
    fields: Vec<String>,
    explicit_fields: bool,
}

fn parse_facets_params(values: &Value) -> Result<ParsedFacets, ApiError> {
    let Some(object) = values.as_object() else {
        return Err(
            crate::process::params::invalid_params("params must be an object")
                .with_detail("field", "params"),
        );
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "filters" | "fields") {
            return Err(crate::process::params::unknown_field(
                key,
                "facets.list params",
            ));
        }
    }
    let filters = match object.get("filters") {
        None => SearchFilters::default(),
        Some(value) => parse_filters(value)?,
    };
    let explicit_fields = object.contains_key("fields");
    let fields = match object.get("fields") {
        None => DEFAULT_FACET_FIELDS
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        Some(value) => {
            let Some(items) = value.as_array() else {
                return Err(invalid(
                    "fields must be an array of strings",
                    "fields",
                    "invalid_type",
                ));
            };
            let mut fields = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(invalid(
                        "fields must be an array of strings",
                        "fields",
                        "invalid_type",
                    ));
                };
                if !FACET_FIELD_NAMES.contains(&name) {
                    return Err(
                        ApiError::new(ErrorCode::InvalidRequest, "unknown facet field")
                            .with_detail("field", name.to_string())
                            .with_detail("reason", "unknown_field"),
                    );
                }
                if !fields.iter().any(|existing| existing == name) {
                    fields.push(name.to_string());
                }
            }
            fields
        }
    };
    Ok(ParsedFacets {
        filters,
        fields,
        explicit_fields,
    })
}

fn facet_value_type(name: &str) -> FacetValueType {
    match name {
        "asset_class"
        | "mime"
        | "format_id"
        | "format_subtype"
        | "model_family"
        | "frame_structure_mode"
        | "series"
        | "category"
        | "collection"
        | "rights_status"
        | "rights_review_status" => FacetValueType::Enum,
        "transparent" | "has_alpha_channel" | "loop" => FacetValueType::Boolean,
        "slot_count" | "playback_frame_count" => FacetValueType::Integer,
        "fps" => FacetValueType::Number,
        _ => FacetValueType::String,
    }
}

fn format_f64_canonical(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn facet_aliases(value: &str, group: &str, groups: &[AliasGroup]) -> Vec<String> {
    if group != "tags" {
        return Vec::new();
    }
    let normalized = normalize_text(value);
    let value_key = value.trim().to_lowercase();
    let mut aliases = Vec::new();
    let mut seen = HashSet::new();
    for alias_group in groups {
        if !alias_group.matches_normalized(&normalized) {
            continue;
        }
        let canonical_key = alias_group.canonical.trim().to_lowercase();
        if canonical_key != value_key && seen.insert(canonical_key) {
            aliases.push(alias_group.canonical.clone());
        }
        for alias in &alias_group.aliases {
            let alias_key = alias.trim().to_lowercase();
            if alias_key != value_key && seen.insert(alias_key) {
                aliases.push(alias.clone());
            }
        }
    }
    aliases
}

pub(super) fn facets_inner(
    state: &CoreState,
    values: &Value,
    auth: &crate::process::dispatch::AuthContext,
) -> Result<Value, ApiError> {
    let parsed = parse_facets_params(values)?;
    let now = now_epoch();
    // Reject revoked sessions and unreadable filters before doing any read-path
    // content repair so unauthorized requests cannot trigger parsing work.
    {
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(
            &conn,
            state.library_id(),
            auth.session().map(|session| session.session_id.as_str()),
        )?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
    }
    crate::content::repair_missing_content_for_read(state)?;
    let (snapshot, scope, collection_names) = {
        let conn = state.db.lock();
        crate::process::dispatch::recheck_session(
            &conn,
            state.library_id(),
            auth.session().map(|session| session.session_id.as_str()),
        )?;
        let scope = AccessScope::load(&conn, auth)?;
        validate_search_filters_for_access(&conn, &scope, &parsed.filters)?;
        let mut snapshot = load_snapshot_for_facets(&conn)?;
        apply_access_to_snapshot(&conn, &mut snapshot, &scope)?;
        let mut statement = crate::storage::db::map_db(
            "facet collections prepare",
            conn.prepare("SELECT collection_id, name FROM collections ORDER BY collection_id ASC"),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let collection_names: BTreeMap<String, String> =
            crate::storage::db::map_db("facet collections query", rows)?
                .into_iter()
                .collect();
        (snapshot, scope, collection_names)
    };
    if parsed.explicit_fields && scope.is_restricted() {
        for name in &parsed.fields {
            let required = match name.as_str() {
                "tags" => Some("tags"),
                "series" => Some("series"),
                "category" => Some("category"),
                "collection" => Some("collections"),
                "rights_status" => Some("valid_until"),
                "rights_review_status" => Some("review_status"),
                "rights_license_scope" => Some("license_scope"),
                "rights_responsible_party" => Some("responsible_party"),
                _ => None,
            };
            if let Some(field) = required
                && !scope.field_potentially_readable(field)
            {
                return Err(field_out_of_scope(field));
            }
        }
    }
    let groups = snapshot.aliases.clone();
    let filtered: Vec<(&Candidate, FilterOutcome)> = snapshot
        .candidates
        .iter()
        .filter_map(|candidate| {
            let outcome = evaluate_filters(candidate, &parsed.filters, &snapshot.normalizer);
            outcome.matched.then_some((candidate, outcome))
        })
        .collect();

    let field_ok = |candidate: &Candidate, field: &str| -> bool {
        scope.is_unrestricted()
            || scope.can_read_field(&candidate.asset_id, &candidate.placement_path, field)
    };
    let facet_field_available = |field: &str| -> bool {
        scope.is_unrestricted() || scope.field_potentially_readable(field)
    };

    let mut result_fields = Vec::with_capacity(parsed.fields.len());
    for name in &parsed.fields {
        if name == "completeness" {
            let mut values = Vec::new();
            for field in COMPLETENESS_FIELD_ORDER {
                let missing = filtered
                    .iter()
                    .filter(|(candidate, _)| {
                        field_ok(candidate, field)
                            && metadata_field_missing(&candidate.metadata, field)
                    })
                    .count() as u64;
                if missing > 0 {
                    values.push(FacetValue {
                        value: (*field).to_string(),
                        aliases: Vec::new(),
                        count: missing,
                    });
                }
            }
            result_fields.push(FacetField {
                name: name.clone(),
                value_type: FacetValueType::String,
                values,
                unknown_count: 0,
            });
            continue;
        }
        let required_field = match name.as_str() {
            "tags" => Some("tags"),
            "series" => Some("series"),
            "category" => Some("category"),
            "collection" => Some("collections"),
            "rights_status" => Some("valid_until"),
            "rights_review_status" => Some("review_status"),
            "rights_license_scope" => Some("license_scope"),
            "rights_responsible_party" => Some("responsible_party"),
            _ => None,
        };
        if let Some(field) = required_field
            && !facet_field_available(field)
        {
            result_fields.push(FacetField {
                name: name.clone(),
                value_type: facet_value_type(name),
                values: Vec::new(),
                unknown_count: 0,
            });
            continue;
        }
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut unknown_count = 0u64;
        for (candidate, outcome) in &filtered {
            let candidate = *candidate;
            let summary = &candidate.version.summary;
            let facts = &candidate.version.technical_facts;
            match name.as_str() {
                "asset_class" => {
                    *counts
                        .entry(assets::asset_class_as_str(candidate.asset_class).to_string())
                        .or_insert(0) += 1;
                }
                "mime" => {
                    *counts.entry(facts.mime.clone()).or_insert(0) += 1;
                }
                "format_id" => match &candidate.format_id {
                    Some(value) => {
                        *counts.entry(value.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "format_subtype" => match &candidate.format_subtype {
                    Some(value) => {
                        *counts.entry(value.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "model_family" => match candidate.model_facts.as_ref() {
                    Some(facts) => {
                        *counts.entry(facts.family.clone()).or_insert(0) += 1;
                    }
                    None => unknown_count += 1,
                },
                "model_action" | "model_skin" | "model_expression" | "model_material"
                | "model_motion_group" => {
                    let values = candidate
                        .model_facts
                        .as_ref()
                        .map(|facts| match name.as_str() {
                            "model_action" => &facts.actions,
                            "model_skin" => &facts.skins,
                            "model_expression" => &facts.expressions,
                            "model_material" => &facts.materials,
                            _ => &facts.motion_groups,
                        });
                    match values {
                        Some(values) => {
                            for value in values {
                                *counts.entry(value.clone()).or_insert(0) += 1;
                            }
                        }
                        None => unknown_count += 1,
                    }
                }
                "frame_structure_mode" => {
                    let mode = match summary.mode {
                        FrameStructureMode::Single => "single",
                        FrameStructureMode::Grid => "grid",
                        FrameStructureMode::Explicit => "explicit",
                        FrameStructureMode::Files => "files",
                        FrameStructureMode::None => "none",
                    };
                    *counts.entry(mode.to_string()).or_insert(0) += 1;
                }
                "transparent" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        let value = facts.transparent_pixel_count > 0;
                        *counts.entry(value.to_string()).or_insert(0) += 1;
                    }
                }
                "has_alpha_channel" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        *counts
                            .entry(facts.has_alpha_channel.to_string())
                            .or_insert(0) += 1;
                    }
                }
                "slot_count" => {
                    if summary.mode == FrameStructureMode::None {
                        unknown_count += 1;
                    } else {
                        *counts.entry(summary.slot_count.to_string()).or_insert(0) += 1;
                    }
                }
                "playback_frame_count" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.playback_frame_count {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "fps" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.fps {
                        Some(value) => {
                            *counts.entry(format_f64_canonical(value)).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "loop" => {
                    let sequence_facts = facts_for(candidate, outcome.matched_sequence.as_deref());
                    match sequence_facts.loop_play {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "tags" => {
                    if !field_ok(candidate, "tags") {
                        continue;
                    }
                    let asset_tags: BTreeSet<String> = candidate
                        .metadata
                        .tags
                        .iter()
                        .map(|tag| snapshot.normalizer.normalize(tag))
                        .filter(|tag| !tag.is_empty())
                        .collect();
                    for tag in asset_tags {
                        *counts.entry(tag).or_insert(0) += 1;
                    }
                }
                "series" => {
                    if !field_ok(candidate, "series") {
                        continue;
                    }
                    let series = candidate
                        .metadata
                        .series
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    match series {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "category" => {
                    if !field_ok(candidate, "category") {
                        continue;
                    }
                    let category = candidate
                        .metadata
                        .category
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    match category {
                        Some(value) => {
                            *counts.entry(value.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "collection" => {
                    if !field_ok(candidate, "collections") {
                        continue;
                    }
                    let mut any = false;
                    for collection_id in &candidate.metadata.collections {
                        if collection_names.contains_key(collection_id) {
                            *counts.entry(collection_id.clone()).or_insert(0) += 1;
                            any = true;
                        }
                    }
                    if !any {
                        unknown_count += 1;
                    }
                }
                "rights_status" => {
                    if !field_ok(candidate, "valid_until") {
                        continue;
                    }
                    match candidate.rights.status_at(now) {
                        RightsStatus::Valid => {
                            *counts.entry("valid".to_string()).or_insert(0) += 1;
                        }
                        RightsStatus::Expired => {
                            *counts.entry("expired".to_string()).or_insert(0) += 1;
                        }
                        RightsStatus::Unknown => unknown_count += 1,
                    }
                }
                "rights_review_status" => {
                    if !field_ok(candidate, "review_status") {
                        continue;
                    }
                    match candidate.rights.review_status() {
                        Some(status) => {
                            *counts.entry(status.as_str().to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "rights_license_scope" => {
                    if !field_ok(candidate, "license_scope") {
                        continue;
                    }
                    let value = candidate.rights.field(RightsField::LicenseScope);
                    match value.value.as_deref().filter(|_| value.known) {
                        Some(text) => {
                            *counts.entry(text.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                "rights_responsible_party" => {
                    if !field_ok(candidate, "responsible_party") {
                        continue;
                    }
                    let value = candidate.rights.field(RightsField::ResponsibleParty);
                    match value.value.as_deref().filter(|_| value.known) {
                        Some(text) => {
                            *counts.entry(text.to_string()).or_insert(0) += 1;
                        }
                        None => unknown_count += 1,
                    }
                }
                _ => {}
            }
        }
        let mut values: Vec<(String, u64)> =
            counts.into_iter().filter(|(_, count)| *count > 0).collect();
        values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let facet_values = values
            .into_iter()
            .map(|(value, count)| {
                let aliases = if name == "collection" {
                    collection_names.get(&value).cloned().into_iter().collect()
                } else {
                    facet_aliases(&value, name, &groups)
                };
                FacetValue {
                    aliases,
                    value,
                    count,
                }
            })
            .collect();
        result_fields.push(FacetField {
            name: name.clone(),
            value_type: facet_value_type(name),
            values: facet_values,
            unknown_count,
        });
    }
    let result = FacetsListResult {
        fields: result_fields,
        index_generation: snapshot.index_generation,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}
