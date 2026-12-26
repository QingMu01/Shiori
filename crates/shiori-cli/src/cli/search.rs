//! `shiori search` and `shiori find-similar`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shiori_api::{
    FindSimilarGranularity, FindSimilarParams, FindSimilarReference, FindSimilarResult,
    SearchFilters, SearchPreviewRequest,
};

use super::content::{content_compact_json, content_file_role_name, content_single_line};
use super::import::{parse_preview_background, parse_preview_kind};
use super::preview::timed_match_text;
use super::session::asset_class_name;
use super::{CliError, admin_client, client_error_message, load_json_or_file, print_json};

pub(crate) struct SearchArgs {
    pub(crate) query: Option<String>,
    pub(crate) filters: Option<String>,
    pub(crate) filters_file: Option<PathBuf>,
    pub(crate) limit: Option<u32>,
    pub(crate) result_level: String,
    pub(crate) cursor: Option<String>,
    pub(crate) collections: Vec<String>,
    pub(crate) series: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) missing_fields: Vec<String>,
}

fn load_search_filters(args: &SearchArgs) -> Result<Option<Value>, CliError> {
    if let Some(path) = &args.filters_file {
        let bytes = fs::read(path).map_err(|error| {
            CliError::new(format!(
                "failed to read filters {}: {error}",
                path.display()
            ))
        })?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| CliError::new(format!("filters file is not valid JSON: {error}")))?;
        if !value.is_object() {
            return Err(CliError::new("filters must be a JSON object"));
        }
        return Ok(Some(value));
    }
    if let Some(raw) = &args.filters {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new("filters must not be empty"));
        }
        let value = if trimmed.starts_with('{') {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|error| CliError::new(format!("filters are not valid JSON: {error}")))?
        } else {
            let bytes = fs::read(trimmed).map_err(|error| {
                CliError::new(format!("failed to read filters {trimmed}: {error}"))
            })?;
            serde_json::from_slice::<Value>(&bytes).map_err(|error| {
                CliError::new(format!("filters file is not valid JSON: {error}"))
            })?
        };
        if !value.is_object() {
            return Err(CliError::new("filters must be a JSON object"));
        }
        return Ok(Some(value));
    }
    Ok(None)
}

pub(crate) fn cmd_search(
    runtime_dir: &Path,
    json_output: bool,
    args: SearchArgs,
) -> Result<(), CliError> {
    if !matches!(args.result_level.as_str(), "asset" | "frame") {
        return Err(CliError::new("result-level must be asset or frame"));
    }
    let mut params = serde_json::Map::new();
    let mut filters = load_search_filters(&args)?;
    if !args.collections.is_empty()
        || args.series.is_some()
        || args.category.is_some()
        || !args.missing_fields.is_empty()
    {
        let object = filters.get_or_insert_with(|| Value::Object(serde_json::Map::new()));
        let Some(map) = object.as_object_mut() else {
            return Err(CliError::new("filters must be a JSON object"));
        };
        if !args.collections.is_empty() {
            map.insert(
                "collection_ids".to_string(),
                Value::Array(
                    args.collections
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(series) = &args.series {
            map.insert("series".to_string(), Value::String(series.clone()));
        }
        if let Some(category) = &args.category {
            map.insert("category".to_string(), Value::String(category.clone()));
        }
        if !args.missing_fields.is_empty() {
            map.insert(
                "missing_fields".to_string(),
                Value::Array(
                    args.missing_fields
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
    }
    if let Some(query) = args.query {
        params.insert("query".to_string(), Value::String(query));
    }
    if let Some(filters) = filters {
        params.insert("filters".to_string(), filters);
    }
    if let Some(limit) = args.limit {
        params.insert("limit".to_string(), Value::from(limit));
    }
    if let Some(cursor) = args.cursor {
        params.insert("cursor".to_string(), Value::String(cursor));
    }
    params.insert("result_level".to_string(), Value::String(args.result_level));
    let mut client = admin_client(runtime_dir)?;
    let value = client
        .call_value("assets.search", Value::Object(params), None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let result: shiori_api::SearchResult = serde_json::from_value(value.clone())
        .map_err(|error| CliError::new(format!("failed to decode search result: {error}")))?;
    if json_output {
        print_json(&value)?;
        return Ok(());
    }
    println!(
        "Results: {} (has_more={}, truncated={}, index_generation={})",
        result.items.len(),
        result.has_more,
        result.truncated,
        result.index_generation
    );
    let modes: Vec<String> = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| mode.as_str().to_string())
        .collect();
    println!(
        "Retrieval: modes=[{}] coverage=active:{}, lexical:{}, semantic:{}, semantic_partial:{}, features:{}, text_vectors:{}, visual_vectors:{}",
        modes.join(","),
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.semantic_indexed,
        result.retrieval.coverage.semantic_partial,
        result.retrieval.coverage.derived_features_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed
    );
    for note in &result.retrieval.notes {
        println!("  note: {note}");
    }
    if !result.interpretation.terms.is_empty() {
        println!("Terms: {}", result.interpretation.terms.join(", "));
    }
    if !result.interpretation.soft_intents.is_empty() {
        let intents = result
            .interpretation
            .soft_intents
            .iter()
            .map(|intent| format!("{}:{}", intent.kind, intent.value))
            .collect::<Vec<_>>()
            .join(", ");
        println!("Soft intents: {intents}");
    }
    println!(
        "Effective filters: {}",
        serde_json::to_string(&result.interpretation.effective_filters).unwrap_or_default()
    );
    for (index, card) in result.items.iter().enumerate() {
        let mut identity = format!("{} @ {}", card.asset_id, card.version_id);
        if let Some(frame_key) = &card.frame_key {
            identity.push_str(&format!(" frame={frame_key}"));
        }
        if let Some(sequence) = &card.sequence {
            identity.push_str(&format!(" sequence={sequence}"));
        }
        if let Some(time_ms) = card.time_ms {
            identity.push_str(&format!(" time_ms={time_ms}"));
        }
        println!("[{:>2}] {identity}", index + 1);
        println!("     asset_class: {}", asset_class_name(card.asset_class));
        if let Some(title) = &card.title {
            println!("     title: {title}");
        }
        if let Some(series) = &card.series {
            println!("     series: {series}");
        }
        if !card.relations.is_empty() {
            let relations = card
                .relations
                .iter()
                .map(|relation| format!("{}:{}", relation.kind.as_str(), relation.asset_id))
                .collect::<Vec<_>>()
                .join(", ");
            println!("     relations: {relations}");
        }
        if let Some(sequence) = &card.matched_sequence {
            println!("     matched_sequence: {sequence}");
        }
        if let Some(frame_key) = &card.matched_frame_key {
            println!("     matched_frame_key: {frame_key}");
        }
        if !card.reasons.is_empty() {
            let reasons = card
                .reasons
                .iter()
                .map(|reason| {
                    format!(
                        "{}:{} - {}",
                        reason.kind.as_str(),
                        reason.field,
                        reason.detail
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            println!("     reasons: {reasons}");
        }
        if let Some(preview) = &card.preview_ref {
            println!("     preview: {}", preview.preview_id);
        }
        if let Some(locations) = &card.content_locations {
            for location in locations {
                let mut line = format!(
                    "     content_location: unit_id={} kind={} locator={} snippet={} file_role={}",
                    location.unit_id,
                    location.kind,
                    content_compact_json(&location.locator),
                    content_single_line(&location.snippet),
                    content_file_role_name(location.file_role)
                );
                if location.ordinal != 0 {
                    line.push_str(&format!(" ordinal={}", location.ordinal));
                }
                if let Some(relative_path) = &location.relative_path {
                    line.push_str(&format!(" relative_path={relative_path}"));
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
                println!("{line}");
            }
        }
        if let Some(timed) = &card.timed_match {
            println!("     {}", timed_match_text("timed_match", timed));
        }
        for (index, timed) in card.timed_matches.iter().enumerate() {
            println!(
                "     {}",
                timed_match_text(&format!("timed_matches[{index}]"), timed)
            );
        }
    }
    for suggestion in &result.suggestions {
        println!("Suggestion: {suggestion}");
    }
    if let Some(cursor) = &result.next_cursor {
        println!("Next cursor: {cursor}");
    }
    Ok(())
}

pub(crate) struct FindSimilarArgs {
    pub(crate) reference: String,
    pub(crate) granularity: String,
    pub(crate) limit: Option<u32>,
    pub(crate) filters: Option<String>,
    pub(crate) preview_kind: Option<String>,
    pub(crate) preview_background: Option<String>,
    pub(crate) preview_columns: Option<u32>,
    pub(crate) preview_inline: bool,
    pub(crate) include_same_asset: bool,
    pub(crate) include_identical_sources: bool,
    pub(crate) cursor: Option<String>,
}

pub(crate) fn cmd_find_similar(
    runtime_dir: &Path,
    json_output: bool,
    args: FindSimilarArgs,
) -> Result<(), CliError> {
    let granularity = match args.granularity.as_str() {
        "asset" => FindSimilarGranularity::Asset,
        "frame" => FindSimilarGranularity::Frame,
        other => {
            return Err(CliError::with_code(
                format!("invalid granularity `{other}` (expected asset or frame)"),
                2,
            ));
        }
    };
    let reference_value = load_json_or_file(&args.reference, "reference")?;
    let reference: FindSimilarReference = serde_json::from_value(reference_value)
        .map_err(|error| CliError::new(format!("invalid reference: {error}")))?;
    let filters = match args.filters {
        Some(raw) => {
            let value = load_json_or_file(&raw, "filters")?;
            Some(
                serde_json::from_value::<SearchFilters>(value)
                    .map_err(|error| CliError::new(format!("invalid filters: {error}")))?,
            )
        }
        None => None,
    };
    let preview = match args.preview_kind {
        Some(kind) => {
            let kind = parse_preview_kind(&kind)?;
            let background = match args.preview_background.as_deref() {
                Some(text) => Some(parse_preview_background(text)?),
                None => None,
            };
            Some(SearchPreviewRequest {
                kind,
                background,
                inline: args.preview_inline.then_some(true),
                columns: args.preview_columns,
                max_size: None,
            })
        }
        None => None,
    };
    let params = FindSimilarParams {
        reference,
        granularity: Some(granularity),
        limit: args.limit,
        filters,
        preview,
        exclude_same_asset: args.include_same_asset.then_some(false),
        include_identical_sources: args.include_identical_sources.then_some(true),
        cursor: args.cursor,
    };
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .assets_find_similar(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
        return Ok(());
    }
    print_find_similar_human(&result);
    Ok(())
}

fn print_find_similar_human(result: &FindSimilarResult) {
    let mut reference = format!(
        "Reference: {} @ {} frames=[{}]",
        result.reference.asset_id,
        result.reference.version_id,
        result.reference.frames.join(",")
    );
    if let Some(frame_key) = &result.reference.frame_key {
        reference.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(sequence) = &result.reference.sequence {
        reference.push_str(&format!(" sequence={sequence}"));
    }
    if let Some(track_id) = &result.reference.track_id {
        reference.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(time_ms) = result.reference.time_ms {
        reference.push_str(&format!(" time_ms={time_ms}"));
    }
    if let Some(start_ms) = result.reference.start_ms {
        reference.push_str(&format!(" start_ms={start_ms}"));
    }
    if let Some(end_ms) = result.reference.end_ms {
        reference.push_str(&format!(" end_ms={end_ms}"));
    }
    if let Some(candidate_set_id) = &result.reference.candidate_set_id {
        reference.push_str(&format!(" candidate_set_id={candidate_set_id}"));
    }
    if let Some(candidate_index) = result.reference.candidate_index {
        reference.push_str(&format!(" candidate_index={candidate_index}"));
    }
    if let Some(candidate_state) = result.reference.candidate_state {
        reference.push_str(&format!(" candidate_state={}", candidate_state.as_str()));
    }
    if let Some(hint) = &result.reference.hint {
        reference.push_str(&format!(" hint={hint}"));
    }
    println!("{reference}");
    println!(
        "Results: {} (has_more={}, truncated={}, index_generation={})",
        result.items.len(),
        result.has_more,
        result.truncated,
        result.index_generation
    );
    let modes: Vec<String> = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| mode.as_str().to_string())
        .collect();
    println!(
        "Retrieval: modes=[{}] coverage=active:{}, lexical:{}, semantic:{}, semantic_partial:{}, features:{}, text_vectors:{}, visual_vectors:{}",
        modes.join(","),
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.semantic_indexed,
        result.retrieval.coverage.semantic_partial,
        result.retrieval.coverage.derived_features_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed
    );
    for note in &result.retrieval.notes {
        println!("  note: {note}");
    }
    for (index, card) in result.items.iter().enumerate() {
        let mut identity = format!("{} @ {}", card.asset_id, card.version_id);
        if let Some(frame_key) = &card.frame_key {
            identity.push_str(&format!(" frame={frame_key}"));
        }
        if let Some(sequence) = &card.sequence {
            identity.push_str(&format!(" sequence={sequence}"));
        }
        println!("[{:>2}] {identity}", index + 1);
        println!("     asset_class: {}", asset_class_name(card.asset_class));
        if let Some(title) = &card.title {
            println!("     title: {title}");
        }
        if let Some(reference) = &card.similar_reference {
            println!(
                "     similar_reference: {} @ {} frame={} similarity={}",
                reference.reference_asset_id,
                reference.reference_version_id,
                reference.reference_frame_key.as_deref().unwrap_or("-"),
                reference.similarity
            );
        }
        if !card.reasons.is_empty() {
            let reasons = card
                .reasons
                .iter()
                .map(|reason| {
                    format!(
                        "{}:{} - {}",
                        reason.kind.as_str(),
                        reason.field,
                        reason.detail
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            println!("     reasons: {reasons}");
        }
        if let Some(preview) = &card.preview_ref {
            println!("     preview: {}", preview.preview_id);
        }
        if let Some(timed) = &card.timed_match {
            println!("     {}", timed_match_text("timed_match", timed));
        }
        for (index, timed) in card.timed_matches.iter().enumerate() {
            println!(
                "     {}",
                timed_match_text(&format!("timed_matches[{index}]"), timed)
            );
        }
    }
    for suggestion in &result.suggestions {
        println!("Suggestion: {suggestion}");
    }
    if let Some(cursor) = &result.next_cursor {
        println!("Next cursor: {cursor}");
    }
}
