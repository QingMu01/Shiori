//! `search_assets`, `list_facets` and `find_similar`: retrieval tools and
//! the numbered result-card text they share.

use serde_json::Value;
use shiori_api::{
    FacetField, FacetsListResult, FindSimilarResult, PreviewManifest, SearchCard, SearchResult,
    SimilarReferenceInfo,
};

use super::text::{
    class_str, compact_json, file_role_str, format_facts, format_reason, format_timed_match,
    preview_background_str, preview_kind_str, processing_state_str, single_line,
};
use super::{ToolOutput, image_block, resource_link, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

fn format_inline_mapping(preview: &PreviewManifest) -> String {
    preview
        .frames
        .iter()
        .map(|frame| match frame.time_ms {
            Some(time_ms) => format!("{} -> {} @ {} ms", frame.label, frame.frame_key, time_ms),
            None => format!("{} -> {}", frame.label, frame.frame_key),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn append_inline_preview_counts(summary: &mut String, returned: Option<u32>, omitted: Option<u32>) {
    if let (Some(returned), Some(omitted)) = (returned, omitted) {
        summary.push_str(&format!(
            "\ninline_preview: returned={returned} omitted={omitted}"
        ));
    }
}

fn format_card(index: usize, card: &SearchCard) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Card {}", index + 1));
    lines.push(format!("asset_id: {}", card.asset_id));
    lines.push(format!("version_id: {}", card.version_id));
    lines.push(format!("asset_class: {}", class_str(card.asset_class)));
    if let Some(title) = &card.title {
        lines.push(format!("title: {title}"));
    }
    if let Some(summary) = &card.summary {
        lines.push(format!("summary: {summary}"));
    }
    if !card.tags.is_empty() {
        lines.push(format!("tags: {}", card.tags.join(", ")));
    }
    if let Some(series) = &card.series {
        lines.push(format!("series: {series}"));
    }
    if !card.relations.is_empty() {
        let relations = card
            .relations
            .iter()
            .map(|relation| format!("{}:{}", relation.kind.as_str(), relation.asset_id))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("relations: {relations}"));
    }
    lines.push(format!("facts: {}", format_facts(&card.facts)));
    if let Some(sequence) = &card.matched_sequence {
        lines.push(format!("matched_sequence: {sequence}"));
    }
    if let Some(frame_key) = &card.matched_frame_key {
        lines.push(format!("matched_frame_key: {frame_key}"));
    }
    if let Some(level) = card.result_level {
        lines.push(format!(
            "result_level: {}",
            match level {
                shiori_api::SearchResultLevel::Asset => "asset",
                shiori_api::SearchResultLevel::Frame => "frame",
            }
        ));
    }
    if let Some(frame_key) = &card.frame_key {
        lines.push(format!("frame_key: {frame_key}"));
    }
    if let Some(sequence) = &card.sequence {
        lines.push(format!("sequence: {sequence}"));
    }
    if let Some(frame_index) = card.frame_index {
        lines.push(format!("frame_index: {frame_index}"));
    }
    if let Some(frame_label) = card.frame_label {
        lines.push(format!("frame_label: {frame_label}"));
    }
    if let Some(time_ms) = card.time_ms {
        lines.push(format!("time_ms: {time_ms}"));
    }
    if !card.reasons.is_empty() {
        let reasons = card
            .reasons
            .iter()
            .map(format_reason)
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("reasons: {reasons}"));
    }
    if let Some(reference) = &card.similar_reference {
        let mut line = format!(
            "similar_reference: reference_asset_id={} reference_version_id={} similarity={}",
            reference.reference_asset_id, reference.reference_version_id, reference.similarity
        );
        if let Some(frame_key) = &reference.reference_frame_key {
            line.push_str(&format!(" reference_frame_key={frame_key}"));
        }
        if let Some(sequence) = &reference.reference_sequence {
            line.push_str(&format!(" reference_sequence={sequence}"));
        }
        lines.push(line);
    }
    lines.push(format!(
        "processing: previews={} search_index={} derived_paused={}",
        processing_state_str(card.processing.previews),
        processing_state_str(card.processing.search_index),
        card.processing.derived_paused
    ));
    if let Some(preview_ref) = &card.preview_ref {
        lines.push(format!(
            "preview_ref: preview_id={} kind={} background={}",
            preview_ref.preview_id,
            preview_kind_str(preview_ref.kind),
            preview_background_str(preview_ref.background)
        ));
    }
    if let Some(inline) = &card.inline_preview {
        lines.push(format!(
            "inline_preview: preview_id={} kind={} frames: {}",
            inline.preview.preview_id,
            preview_kind_str(inline.preview.kind),
            format_inline_mapping(&inline.preview)
        ));
    }
    if let Some(locations) = &card.content_locations {
        for (index, location) in locations.iter().enumerate() {
            let mut line = format!(
                "content_location[{}]: unit_id={} kind={} locator={} snippet={}",
                index,
                location.unit_id,
                location.kind,
                compact_json(&location.locator),
                single_line(&location.snippet)
            );
            line.push_str(&format!(" file_role={}", file_role_str(location.file_role)));
            if location.ordinal != 0 {
                line.push_str(&format!(" ordinal={}", location.ordinal));
            }
            if let Some(relative_path) = &location.relative_path {
                line.push_str(&format!(" relative_path={relative_path}"));
            }
            if let Some(text_sha256) = &location.text_sha256 {
                line.push_str(&format!(" text_sha256={text_sha256}"));
            }
            if let Some(track_id) = &location.track_id {
                line.push_str(&format!(" track_id={track_id}"));
            }
            if let Some(start_ms) = location.start_ms {
                line.push_str(&format!(" start_ms={start_ms}"));
            }
            if let Some(end_ms) = location.end_ms {
                line.push_str(&format!(" end_ms={end_ms}"));
            }
            lines.push(line);
        }
    }
    if let Some(timed) = &card.timed_match {
        lines.push(format_timed_match("timed_match", timed));
    }
    for (index, timed) in card.timed_matches.iter().enumerate() {
        lines.push(format_timed_match(
            &format!("timed_matches[{index}]"),
            timed,
        ));
    }
    lines.join("\n")
}

pub(super) fn search_assets(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("assets.search", arguments.clone())?;
    let result: SearchResult = parse_result(raw.clone())?;
    let interpretation = serde_json::to_string(&result.interpretation).unwrap_or_default();
    let modes = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| mode.as_str().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut summary = format!(
        "Search: {interpretation}\ncards: {} (has_more={}, truncated={}, truncation_reasons={}, index_generation={})\nretrieval: modes=[{modes}] coverage=total_active:{}, lexical_indexed:{}, semantic_indexed:{}, derived_features_indexed:{}, text_vector_indexed:{}, visual_vector_indexed:{} notes={}",
        result.items.len(),
        result.has_more,
        result.truncated,
        result.truncation_reasons.join(","),
        result.index_generation,
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.semantic_indexed,
        result.retrieval.coverage.derived_features_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed,
        result.retrieval.notes.join("; "),
    );
    append_inline_preview_counts(
        &mut summary,
        result.inline_preview_returned,
        result.inline_preview_omitted,
    );
    if let Some(cursor) = &result.next_cursor {
        summary.push_str(&format!("\nnext_cursor: {cursor}"));
    }
    if !result.suggestions.is_empty() {
        summary.push_str(&format!("\nsuggestions: {}", result.suggestions.join("; ")));
    }
    let mut content = vec![text_block(summary)];
    for (index, card) in result.items.iter().enumerate() {
        append_card_content(&mut content, index, card);
    }
    Ok(ToolOutput {
        content,
        structured: raw,
    })
}

fn append_card_content(content: &mut Vec<Value>, index: usize, card: &SearchCard) {
    content.push(text_block(format_card(index, card)));
    if let Some(inline) = &card.inline_preview {
        content.push(image_block(inline.data_base64.clone(), "image/png"));
    }
    if let Some(preview_ref) = &card.preview_ref {
        content.push(resource_link(
            format!("shiori://preview/{}", preview_ref.preview_id),
            format!("preview {}", preview_ref.preview_id),
            "image/png".to_string(),
        ));
    }
}

fn format_facet_field(field: &FacetField) -> String {
    let value_type = match field.value_type {
        shiori_api::FacetValueType::Enum => "enum",
        shiori_api::FacetValueType::Boolean => "boolean",
        shiori_api::FacetValueType::Integer => "integer",
        shiori_api::FacetValueType::Number => "number",
        shiori_api::FacetValueType::String => "string",
    };
    let values = if field.values.is_empty() {
        "none".to_string()
    } else {
        field
            .values
            .iter()
            .map(|value| {
                if value.aliases.is_empty() {
                    format!("{} ({})", value.value, value.count)
                } else {
                    format!(
                        "{} [aliases: {}] ({})",
                        value.value,
                        value.aliases.join(", "),
                        value.count
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    format!(
        "{} [{}] unknown_count={}: {}",
        field.name, value_type, field.unknown_count, values
    )
}

pub(super) fn list_facets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("facets.list", arguments.clone())?;
    let result: FacetsListResult = parse_result(raw.clone())?;
    let mut lines = vec![format!("index_generation: {}", result.index_generation)];
    for field in &result.fields {
        lines.push(format_facet_field(field));
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

fn format_similar_reference_text(reference: &SimilarReferenceInfo) -> String {
    let mut line = format!(
        "reference: asset_id={} version_id={} frames=[{}]",
        reference.asset_id,
        reference.version_id,
        reference.frames.join(",")
    );
    if let Some(frame_key) = &reference.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(sequence) = &reference.sequence {
        line.push_str(&format!(" sequence={sequence}"));
    }
    if let Some(track_id) = &reference.track_id {
        line.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(time_ms) = reference.time_ms {
        line.push_str(&format!(" time_ms={time_ms}"));
    }
    if let Some(start_ms) = reference.start_ms {
        line.push_str(&format!(" start_ms={start_ms}"));
    }
    if let Some(end_ms) = reference.end_ms {
        line.push_str(&format!(" end_ms={end_ms}"));
    }
    if let Some(candidate_set_id) = &reference.candidate_set_id {
        line.push_str(&format!(" candidate_set_id={candidate_set_id}"));
    }
    if let Some(candidate_index) = reference.candidate_index {
        line.push_str(&format!(" candidate_index={candidate_index}"));
    }
    if let Some(candidate_state) = reference.candidate_state {
        line.push_str(&format!(" candidate_state={}", candidate_state.as_str()));
    }
    if let Some(state_reason) = &reference.state_reason {
        line.push_str(&format!(" state_reason={state_reason}"));
    }
    if let Some(hint) = &reference.hint {
        line.push_str(&format!(" hint={hint}"));
    }
    line
}

pub(super) fn find_similar(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("assets.find_similar", arguments.clone())?;
    let result: FindSimilarResult = parse_result(raw.clone())?;
    let modes = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| mode.as_str().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut summary = format!(
        "Find similar: {}\ncards: {} (has_more={}, truncated={}, truncation_reasons={}, index_generation={})\nretrieval: modes=[{modes}] coverage=total_active:{}, lexical_indexed:{}, semantic_indexed:{}, derived_features_indexed:{}, text_vector_indexed:{}, visual_vector_indexed:{} notes={}",
        format_similar_reference_text(&result.reference),
        result.items.len(),
        result.has_more,
        result.truncated,
        result.truncation_reasons.join(","),
        result.index_generation,
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.semantic_indexed,
        result.retrieval.coverage.derived_features_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed,
        result.retrieval.notes.join("; "),
    );
    append_inline_preview_counts(
        &mut summary,
        result.inline_preview_returned,
        result.inline_preview_omitted,
    );
    if let Some(cursor) = &result.next_cursor {
        summary.push_str(&format!("\nnext_cursor: {cursor}"));
    }
    if !result.suggestions.is_empty() {
        summary.push_str(&format!("\nsuggestions: {}", result.suggestions.join("; ")));
    }
    let mut content = vec![text_block(summary)];
    for (index, card) in result.items.iter().enumerate() {
        append_card_content(&mut content, index, card);
    }
    Ok(ToolOutput {
        content,
        structured: raw,
    })
}
