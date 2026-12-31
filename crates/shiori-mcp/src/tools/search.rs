//! `search_assets`, `list_facets` and `find_similar`: retrieval tools and
//! the numbered result-card text they share.

use serde_json::Value;
use shiori_api::{
    ApiError, FacetField, FacetsListResult, FindSimilarResult, PreviewManifest, SearchCard,
    SearchFilters, SearchPreviewRequest, SearchResult, SearchResultLevel, SimilarReferenceInfo,
};
use shiori_hub::HubSearchParams;

use super::text::{
    class_str, compact_json, file_role_str, format_facts, format_reason, format_timed_match,
    preview_background_str, preview_kind_str, processing_state_str, single_line,
};
use super::{ToolOutput, image_block, resource_link, text_block};
use crate::context::CallContext;
use crate::core_client::{CoreError, parse_result};
use crate::workspace::{
    WorkspaceConfig, WorkspaceSnapshot, hub_error_to_api, invalid_request_error,
};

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

pub(crate) fn format_card(index: usize, card: &SearchCard) -> String {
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

pub(super) fn search_assets(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("assets.search", arguments.clone())?;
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
        append_card_content(&mut content, index, card, ctx);
    }
    Ok(ToolOutput {
        content,
        structured: raw,
    })
}

fn append_card_content(
    content: &mut Vec<Value>,
    index: usize,
    card: &SearchCard,
    ctx: &CallContext,
) {
    content.push(text_block(format_card(index, card)));
    if let Some(inline) = &card.inline_preview {
        content.push(image_block(inline.data_base64.clone(), "image/png"));
    }
    if let Some(preview_ref) = &card.preview_ref {
        content.push(resource_link(
            ctx.preview_uri(&preview_ref.preview_id),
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

pub(super) fn list_facets(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("facets.list", arguments.clone())?;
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

pub(super) fn find_similar(ctx: &CallContext, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = ctx.call_value("assets.find_similar", arguments.clone())?;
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
        append_card_content(&mut content, index, card, ctx);
    }
    Ok(ToolOutput {
        content,
        structured: raw,
    })
}

/// Explicit multi-library workspace search through the hub's shared RRF and
/// deduplication pipeline. Cards keep their own library attribution; preview
/// resources use workspace-qualified URIs.
pub(crate) fn execute_workspace_multi_search(
    config: &WorkspaceConfig,
    snapshot: &WorkspaceSnapshot,
    arguments: &Value,
) -> Result<ToolOutput, ApiError> {
    let raw_libraries: Vec<String> = arguments
        .get("libraries")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let libraries = snapshot.resolve_explicit_libraries(&raw_libraries)?;
    let query = arguments
        .get("query")
        .and_then(Value::as_str)
        .map(str::to_string);
    let filters = match arguments.get("filters") {
        None | Some(Value::Null) => SearchFilters::default(),
        Some(value) => serde_json::from_value::<SearchFilters>(value.clone())
            .map_err(|_| invalid_request_error("filters", "invalid_value", "filters is invalid"))?,
    };
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as u32);
    let cursor = arguments
        .get("cursor")
        .and_then(Value::as_str)
        .map(str::to_string);
    let preview = match arguments.get("preview") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            serde_json::from_value::<SearchPreviewRequest>(value.clone()).map_err(|_| {
                invalid_request_error("preview", "invalid_value", "preview is invalid")
            })?,
        ),
    };
    let result_level = match arguments.get("result_level").and_then(Value::as_str) {
        None => None,
        Some("asset") => Some(SearchResultLevel::Asset),
        Some("frame") => Some(SearchResultLevel::Frame),
        Some(_) => {
            return Err(invalid_request_error(
                "result_level",
                "invalid_value",
                "result_level is invalid",
            ));
        }
    };
    let params = HubSearchParams {
        query,
        filters,
        limit,
        cursor,
        libraries: Some(libraries),
        principal: None,
        preview,
        result_level,
    };
    let hub = shiori_hub::Hub::new(config.hub_dir());
    let result = hub
        .search_workspace_with_provider(
            config.workspace_id(),
            config.principal(),
            params,
            |record, principal| config.provider_client(record, principal),
        )
        .map_err(|error| hub_error_to_api(error, Some(snapshot)))?;

    let structured = serde_json::to_value(&result).unwrap_or(Value::Null);
    let filters_text = serde_json::to_string(&result.filters).unwrap_or_default();
    let mut summary_lines = vec![
        format!(
            "Search workspace: {}",
            result.query.as_deref().unwrap_or("-")
        ),
        format!(
            "cards: {} (has_more={}, truncated={}, truncation_reasons={}, notes={})",
            result.items.len(),
            result.has_more,
            result.truncated,
            result.truncation_reasons.join(","),
            result.notes.join("; ")
        ),
        format!("filters: {filters_text}"),
        format!(
            "coverage: requested={} online={} offline={} partial={}",
            result.coverage.requested,
            result.coverage.online,
            result.coverage.offline,
            result.coverage.partial
        ),
        format!(
            "index_generations: {}",
            if result.index_generations.is_empty() {
                "none".to_string()
            } else {
                result
                    .index_generations
                    .iter()
                    .map(|(library_id, generation)| format!("{library_id}={generation}"))
                    .collect::<Vec<_>>()
                    .join(",")
            }
        ),
    ];
    for library in &result.coverage.libraries {
        summary_lines.push(format!(
            "coverage_library: alias={} library_id={} name={} online={} index_generation={} error_code={} error={}",
            library.library_alias,
            library.library_id,
            library.library_name.as_deref().unwrap_or("-"),
            library.online,
            library
                .index_generation
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            library.error_code.as_deref().unwrap_or("-"),
            library.error.as_deref().unwrap_or("-")
        ));
    }
    if let Some(cursor) = &result.next_cursor {
        summary_lines.push(format!("next_cursor: {cursor}"));
    }
    let mut content = vec![text_block(summary_lines.join("\n"))];
    for (index, card) in result.items.iter().enumerate() {
        let mut text = format_card(index, &card.card);
        text.push_str(&format!(
            "\nlibrary: alias={} library_id={}",
            card.library_alias, card.library_id
        ));
        if let Some(name) = &card.library_name {
            text.push_str(&format!(" name={name}"));
        }
        text.push_str(&format!("\nrank: {} score: {}", card.rank, card.score));
        text.push_str(&format!("\nshared_version_id: {}", card.shared_version_id));
        if !card.duplicate_sources.is_empty() {
            text.push_str(&format!(
                "\nduplicate_sources: {}",
                card.duplicate_sources.len()
            ));
            for (dup_index, source) in card.duplicate_sources.iter().enumerate() {
                let mut line = format!(
                    "duplicate_source[{dup_index}]: alias={} library_id={} asset_id={} version_id={} rank={} score={}",
                    source.library_alias,
                    source.library_id,
                    source.asset_id,
                    source.version_id,
                    source.rank,
                    source.score
                );
                if let Some(name) = &source.library_name {
                    line.push_str(&format!(" library_name={name}"));
                }
                if let Some(title) = &source.title {
                    line.push_str(&format!(" title={title}"));
                }
                text.push_str(&format!("\n{line}"));
            }
        }
        content.push(text_block(text));
        if let Some(inline) = &card.card.inline_preview {
            content.push(image_block(inline.data_base64.clone(), "image/png"));
        }
        if let Some(preview_ref) = &card.card.preview_ref {
            content.push(resource_link(
                format!(
                    "shiori://library/{}/preview/{}",
                    card.library_alias, preview_ref.preview_id
                ),
                format!("preview {}", preview_ref.preview_id),
                "image/png".to_string(),
            ));
        }
    }
    Ok(ToolOutput {
        content,
        structured,
    })
}
