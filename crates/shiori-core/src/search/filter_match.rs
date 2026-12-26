//! Filter evaluation against candidates and sequences.

use std::collections::BTreeSet;

use shiori_api::{
    FrameStructureMode, HitReason, HitReasonKind, MetadataFields, RightsField, SearchFilters,
    SequenceView,
};

use super::snapshot::Candidate;
use crate::assets;
use crate::storage::time::now_epoch;

pub(super) fn metadata_field_missing(metadata: &MetadataFields, field: &str) -> bool {
    crate::metadata::field_missing(metadata, field)
}

fn has_sequence_filters(filters: &SearchFilters) -> bool {
    filters.playback_frame_count.is_some() || filters.fps.is_some() || filters.loop_play.is_some()
}

fn match_sequence<'a>(
    sequences: &'a [SequenceView],
    filters: &SearchFilters,
) -> Option<&'a SequenceView> {
    sequences.iter().find(|sequence| {
        if let Some(expected) = filters.playback_frame_count
            && sequence.frames.len() as u32 != expected
        {
            return false;
        }
        if let Some(expected) = filters.fps
            && sequence.fps != Some(expected)
        {
            return false;
        }
        if let Some(expected) = filters.loop_play
            && sequence.loop_play != expected
        {
            return false;
        }
        true
    })
}

pub(crate) struct FilterOutcome {
    pub(crate) matched: bool,
    pub(crate) matched_sequence: Option<String>,
    pub(crate) reasons: Vec<HitReason>,
}

fn filter_reason(field: &str, detail: String) -> HitReason {
    HitReason {
        kind: HitReasonKind::Filter,
        field: field.to_string(),
        detail,
    }
}

pub(crate) fn evaluate_filters(
    candidate: &Candidate,
    filters: &SearchFilters,
    normalizer: &crate::metadata::TagNormalizer,
) -> FilterOutcome {
    let facts = &candidate.version.technical_facts;
    let summary = &candidate.version.summary;
    let is_frame_asset = candidate.version.frame_map.mode != FrameStructureMode::None;
    let mut reasons = Vec::new();

    if let Some(expected) = filters.asset_class {
        if candidate.asset_class != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "asset_class",
            format!("asset_class is {}", assets::asset_class_as_str(expected)),
        ));
    }
    if let Some(expected) = &filters.mime {
        if &facts.mime != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("mime", format!("mime is {expected}")));
    }
    if let Some(expected) = &filters.format_id {
        if candidate.format_id.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "format_id",
            format!("format_id is {expected}"),
        ));
    }
    if let Some(expected) = &filters.format_subtype {
        if candidate.format_subtype.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "format_subtype",
            format!("format_subtype is {expected}"),
        ));
    }
    if let Some(expected) = &filters.model_family
        && !candidate
            .model_facts
            .as_ref()
            .is_some_and(|facts| &facts.family == expected)
    {
        return FilterOutcome {
            matched: false,
            matched_sequence: None,
            reasons,
        };
    }
    if let Some(expected) = &filters.model_family {
        reasons.push(filter_reason(
            "model_family",
            format!("model_family is {expected}"),
        ));
    }
    for (field, expected, facts_values) in [
        (
            "model_action",
            filters.model_action.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.actions),
        ),
        (
            "model_skin",
            filters.model_skin.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.skins),
        ),
        (
            "model_expression",
            filters.model_expression.as_ref(),
            candidate
                .model_facts
                .as_ref()
                .map(|facts| &facts.expressions),
        ),
        (
            "model_material",
            filters.model_material.as_ref(),
            candidate.model_facts.as_ref().map(|facts| &facts.materials),
        ),
        (
            "model_motion_group",
            filters.model_motion_group.as_ref(),
            candidate
                .model_facts
                .as_ref()
                .map(|facts| &facts.motion_groups),
        ),
    ] {
        let Some(expected) = expected else { continue };
        if !facts_values.is_some_and(|values| values.iter().any(|value| value == expected)) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(field, format!("{field} is {expected}")));
    }
    if let Some(expected) = filters.width {
        if !is_frame_asset || facts.source_width != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "width",
            format!("source width is {expected}"),
        ));
    }
    if let Some(expected) = filters.height {
        if !is_frame_asset || facts.source_height != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "height",
            format!("source height is {expected}"),
        ));
    }
    if let Some(cell) = filters.cell_size {
        if !is_frame_asset
            || summary.cell_width != Some(cell.width)
            || summary.cell_height != Some(cell.height)
        {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "cell_size",
            format!("cell size is {}x{}", cell.width, cell.height),
        ));
    }
    if let Some(expected) = filters.transparent {
        if !is_frame_asset {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let has_transparency = facts.transparent_pixel_count > 0;
        if has_transparency != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let detail = if expected {
            format!(
                "contains {} transparent pixels",
                facts.transparent_pixel_count
            )
        } else {
            "has no transparent pixels".to_string()
        };
        reasons.push(filter_reason("transparent", detail));
    }
    if let Some(expected) = filters.has_alpha_channel {
        if !is_frame_asset || facts.has_alpha_channel != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "has_alpha_channel",
            format!("has_alpha_channel is {expected}"),
        ));
    }
    if let Some(expected) = filters.frame_structure_mode {
        if expected != FrameStructureMode::None && !is_frame_asset {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        if summary.mode != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let mode = match expected {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
            FrameStructureMode::None => "none",
        };
        reasons.push(filter_reason(
            "frame_structure_mode",
            format!("frame structure mode is {mode}"),
        ));
    }
    if let Some(expected) = filters.slot_count {
        if !is_frame_asset || summary.slot_count != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "slot_count",
            format!("slot count is {expected}"),
        ));
    }
    let mut matched_sequence = None;
    if has_sequence_filters(filters) {
        let Some(sequence) = match_sequence(&candidate.version.sequences, filters) else {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        };
        matched_sequence = Some(sequence.name.clone());
        if let Some(expected) = filters.playback_frame_count {
            reasons.push(filter_reason(
                "playback_frame_count",
                format!("{} sequence has {expected} frames", sequence.name),
            ));
        }
        if let Some(expected) = filters.fps {
            reasons.push(filter_reason(
                "fps",
                format!("{} sequence has fps {expected}", sequence.name),
            ));
        }
        if let Some(expected) = filters.loop_play {
            reasons.push(filter_reason(
                "loop",
                format!("{} sequence loop is {expected}", sequence.name),
            ));
        }
    }
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            if !candidate_field_readable(candidate, field)
                || !metadata_field_missing(&candidate.metadata, field)
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !fields.is_empty() {
            reasons.push(filter_reason(
                "missing_fields",
                format!("missing metadata fields: {}", fields.join(", ")),
            ));
        }
    }
    if let Some(tags) = &filters.tags {
        if !candidate_field_readable(candidate, "tags") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let asset_tags: BTreeSet<String> = candidate
            .metadata
            .tags
            .iter()
            .map(|tag| normalizer.normalize(tag))
            .filter(|tag| !tag.is_empty())
            .collect();
        for tag in tags {
            let normalized = normalizer.normalize(tag);
            if !asset_tags.contains(&normalized) {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !tags.is_empty() {
            let display: Vec<String> = tags.iter().map(|tag| normalizer.normalize(tag)).collect();
            reasons.push(filter_reason(
                "tags",
                format!("has tags: {}", display.join(", ")),
            ));
        }
    }
    if let Some(collection_ids) = &filters.collection_ids {
        if !candidate_field_readable(candidate, "collections") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        for collection_id in collection_ids {
            if !candidate
                .metadata
                .collections
                .iter()
                .any(|id| id == collection_id)
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        reasons.push(filter_reason(
            "collection_ids",
            format!("belongs to collections: {}", collection_ids.join(", ")),
        ));
    }
    if let Some(series) = &filters.series {
        if !candidate_field_readable(candidate, "series") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let expected = series.trim();
        let actual = candidate
            .metadata
            .series
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        if actual.is_empty() || actual != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("series", format!("series is {expected}")));
    }
    if let Some(category) = &filters.category {
        if !candidate_field_readable(candidate, "category") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let expected = category.trim();
        let actual = candidate
            .metadata
            .category
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        if actual.is_empty() || actual != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason("category", format!("category is {expected}")));
    }
    if let Some(expected) = filters.rights_status {
        if !candidate_field_readable(candidate, "valid_until") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.status_at(now_epoch());
        if actual != expected {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_status",
            format!("rights status is {}", actual.as_str()),
        ));
    }
    if let Some(expected) = filters.rights_review_status {
        if !candidate_field_readable(candidate, "review_status") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        if candidate.rights.review_status() != Some(expected) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_review_status",
            format!("rights review status is {}", expected.as_str()),
        ));
    }
    if let Some(expected) = &filters.rights_license_scope {
        if !candidate_field_readable(candidate, "license_scope") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.field(RightsField::LicenseScope);
        if !actual.known || actual.value.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_license_scope",
            format!("license scope is {expected}"),
        ));
    }
    if let Some(expected) = &filters.rights_responsible_party {
        if !candidate_field_readable(candidate, "responsible_party") {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        let actual = candidate.rights.field(RightsField::ResponsibleParty);
        if !actual.known || actual.value.as_deref() != Some(expected.as_str()) {
            return FilterOutcome {
                matched: false,
                matched_sequence: None,
                reasons,
            };
        }
        reasons.push(filter_reason(
            "rights_responsible_party",
            format!("responsible party is {expected}"),
        ));
    }
    if let Some(fields) = &filters.rights_missing_fields {
        for field_name in fields {
            let Some(field) = RightsField::parse_text(field_name) else {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            };
            if !candidate_field_readable(candidate, field.as_str())
                || candidate.rights.field(field).known
            {
                return FilterOutcome {
                    matched: false,
                    matched_sequence: None,
                    reasons,
                };
            }
        }
        if !fields.is_empty() {
            reasons.push(filter_reason(
                "rights_missing_fields",
                format!("rights fields unknown: {}", fields.join(", ")),
            ));
        }
    }
    FilterOutcome {
        matched: true,
        matched_sequence,
        reasons,
    }
}

fn candidate_field_readable(candidate: &Candidate, field: &str) -> bool {
    candidate
        .readable_fields
        .as_ref()
        .is_none_or(|set| set.contains(field))
}
