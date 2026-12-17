//! `tools/call` execution and content-block formatting for the read-only tool
//! set (docs/contracts/mcp.md §3).

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetView, AssetsGetResult, ContentReadResult, ErrorCode, FacetField,
    FacetsListResult, FileRole, FrameStructureSummary, HitReason, JobResult, JobView, PreviewFrame,
    PreviewManifest, PreviewReadResult, ProcessingState, Rect, SearchCard, SearchResult,
    TechnicalFacts,
};

use crate::core_client::{CoreConfig, CoreError, parse_result};

pub struct ToolOutput {
    pub content: Vec<Value>,
    pub structured: Value,
}

impl ToolOutput {
    pub fn into_result(self) -> Value {
        json!({
            "isError": false,
            "content": self.content,
            "structuredContent": self.structured,
        })
    }
}

pub fn unknown_tool_error(name: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, format!("unknown tool `{name}`"))
        .with_detail("reason", "unknown_tool")
        .with_detail("tool", name)
}

pub fn tool_error(error: &ApiError) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": format!("{}: {}", error.code, error.message) }],
        "structuredContent": { "error": error },
    })
}

fn text_block(text: impl Into<String>) -> Value {
    json!({ "type": "text", "text": text.into() })
}

fn image_block(data: impl Into<String>, mime: impl Into<String>) -> Value {
    json!({ "type": "image", "data": data.into(), "mimeType": mime.into() })
}

fn resource_link(uri: String, name: String, mime: String) -> Value {
    json!({ "type": "resource_link", "uri": uri, "name": name, "mimeType": mime })
}

pub fn execute_tool(
    config: &CoreConfig,
    name: &str,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    match name {
        "search_assets" => search_assets(config, arguments),
        "get_assets" => get_assets(config, arguments),
        "get_previews" => get_previews(config, arguments),
        "read_content" => read_content(config, arguments),
        "list_facets" => list_facets(config, arguments),
        "get_job" => get_job(config, arguments),
        _ => Err(CoreError::Api(unknown_tool_error(name))),
    }
}

fn file_role_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Primary => "primary",
        FileRole::Attachment => "attachment",
        FileRole::AtlasMetadata => "atlas_metadata",
        FileRole::Texture => "texture",
        FileRole::Skeleton => "skeleton",
        FileRole::Other => "other",
    }
}

fn processing_state_str(state: ProcessingState) -> &'static str {
    match state {
        ProcessingState::Ready => "ready",
        ProcessingState::Pending => "pending",
        ProcessingState::Missing => "missing",
    }
}

fn rect_str(rect: &Rect) -> String {
    format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height)
}

fn format_facts(facts: &shiori_api::SearchFacts) -> String {
    let mut parts = vec![
        format!("source={}x{}", facts.source_width, facts.source_height),
        format!(
            "mode={}",
            serde_json::to_value(facts.frame_structure_mode)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!("slots={}", facts.slot_count),
        format!("empty_slots={}", facts.empty_slot_count),
        format!("has_alpha_channel={}", facts.has_alpha_channel),
        format!("transparent_pixel_count={}", facts.transparent_pixel_count),
        format!("is_fully_opaque={}", facts.is_fully_opaque),
    ];
    if let (Some(width), Some(height)) = (facts.cell_width, facts.cell_height) {
        parts.push(format!("cell={width}x{height}"));
    }
    if let Some(count) = facts.playback_frame_count {
        parts.push(format!("playback_frame_count={count}"));
    }
    if let Some(fps) = facts.fps {
        parts.push(format!("fps={fps}"));
    }
    if let Some(loop_play) = facts.loop_play {
        parts.push(format!("loop={loop_play}"));
    }
    parts.join(" ")
}

fn format_reason(reason: &HitReason) -> String {
    let kind = match reason.kind {
        shiori_api::HitReasonKind::Lexical => "lexical",
        shiori_api::HitReasonKind::Filter => "filter",
        shiori_api::HitReasonKind::Semantic => "semantic",
        shiori_api::HitReasonKind::Derived => "derived",
        shiori_api::HitReasonKind::TextVector => "text_vector",
        shiori_api::HitReasonKind::VisualVector => "visual_vector",
        shiori_api::HitReasonKind::Frame => "frame",
        shiori_api::HitReasonKind::Rerank => "rerank",
    };
    format!("{}:{} - {}", kind, reason.field, reason.detail)
}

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
    lines.join("\n")
}

fn class_str(class: shiori_api::AssetClass) -> &'static str {
    match class {
        shiori_api::AssetClass::StaticImage => "static_image",
        shiori_api::AssetClass::FrameSequence => "frame_sequence",
    }
}

fn preview_kind_str(kind: shiori_api::PreviewKind) -> &'static str {
    match kind {
        shiori_api::PreviewKind::Frame => "frame",
        shiori_api::PreviewKind::ContactSheet => "contact_sheet",
        shiori_api::PreviewKind::Filmstrip => "filmstrip",
        shiori_api::PreviewKind::SlotOverlay => "slot_overlay",
    }
}

fn preview_background_str(background: shiori_api::PreviewBackground) -> &'static str {
    match background {
        shiori_api::PreviewBackground::Checkerboard => "checkerboard",
        shiori_api::PreviewBackground::Light => "light",
        shiori_api::PreviewBackground::Dark => "dark",
    }
}

fn search_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("assets.search", arguments.clone())?;
    let result: SearchResult = parse_result(raw.clone())?;
    let interpretation = serde_json::to_string(&result.interpretation).unwrap_or_default();
    let modes = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| match mode {
            shiori_api::RetrievalMode::Lexical => "lexical".to_string(),
            shiori_api::RetrievalMode::TextVector => "text_vector".to_string(),
            shiori_api::RetrievalMode::VisualVector => "visual_vector".to_string(),
            shiori_api::RetrievalMode::FrameIndex => "frame_index".to_string(),
            shiori_api::RetrievalMode::Rerank => "rerank".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut summary = format!(
        "Search: {interpretation}\ncards: {} (has_more={}, truncated={}, truncation_reasons={}, index_generation={})\nretrieval: modes=[{modes}] coverage=total_active:{}, lexical_indexed:{}, text_vector_indexed:{}, visual_vector_indexed:{} notes={}",
        result.items.len(),
        result.has_more,
        result.truncated,
        result.truncation_reasons.join(","),
        result.index_generation,
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed,
        result.retrieval.notes.join("; "),
    );
    if let Some(cursor) = &result.next_cursor {
        summary.push_str(&format!("\nnext_cursor: {cursor}"));
    }
    if !result.suggestions.is_empty() {
        summary.push_str(&format!("\nsuggestions: {}", result.suggestions.join("; ")));
    }
    let mut content = vec![text_block(summary)];
    for (index, card) in result.items.iter().enumerate() {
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
    Ok(ToolOutput {
        content,
        structured: raw,
    })
}

fn format_technical_facts(facts: &TechnicalFacts) -> String {
    format!(
        "mime={} size_bytes={} sha256={} source={}x{} has_alpha_channel={} total_pixel_count={} transparent_pixel_count={} is_fully_opaque={}",
        facts.mime,
        facts.size_bytes,
        facts.sha256,
        facts.source_width,
        facts.source_height,
        facts.has_alpha_channel,
        facts.total_pixel_count,
        facts.transparent_pixel_count,
        facts.is_fully_opaque
    )
}

fn format_summary(summary: &FrameStructureSummary) -> String {
    format!(
        "mode={} slot_count={} empty_slot_count={} cell={} playback_frame_count={} fps={} loop={} default_sequence={}",
        serde_json::to_value(summary.mode)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        summary.slot_count,
        summary.empty_slot_count,
        match (summary.cell_width, summary.cell_height) {
            (Some(width), Some(height)) => format!("{width}x{height}"),
            _ => "unknown".to_string(),
        },
        summary
            .playback_frame_count
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .fps
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .loop_play
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        summary
            .default_sequence
            .clone()
            .unwrap_or_else(|| "-".to_string())
    )
}

fn format_asset_view(view: &AssetView) -> String {
    let metadata = &view.metadata.fields;
    let tags = if metadata.tags.is_empty() {
        "-".to_string()
    } else {
        metadata.tags.join(", ")
    };
    let mut lines = vec![
        format!("asset_id: {}", view.asset_id),
        format!("selected_version_id: {}", view.selected_version_id),
        format!("current_version_id: {}", view.current_version_id),
        format!(
            "lifecycle: {}",
            serde_json::to_value(view.lifecycle.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!("metadata_revision: {}", view.metadata_revision),
        format!("title: {}", metadata.title.as_deref().unwrap_or("-")),
        format!("tags: {tags}"),
        format!(
            "technical_facts: {}",
            format_technical_facts(&view.version.technical_facts)
        ),
        format!(
            "frame_structure_summary: {}",
            format_summary(&view.version.frame_structure_summary)
        ),
        format!(
            "version: number={} origin={}",
            view.version.version_number,
            serde_json::to_value(view.version.origin)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
    ];
    if let Some(trashed_at) = &view.lifecycle.trashed_at {
        lines.push(format!("trashed_at: {trashed_at}"));
    }
    if let Some(purge_after) = &view.lifecycle.purge_after {
        lines.push(format!("purge_after: {purge_after}"));
    }
    lines.join("\n")
}

fn get_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("assets.get", arguments.clone())?;
    let result: AssetsGetResult = parse_result(raw.clone())?;
    let mut lines = Vec::new();
    for item in &result.items {
        lines.push(format!("asset_id: {}", item.asset_id));
        match (&item.asset, &item.error) {
            (Some(asset), _) => lines.push(format_asset_view(asset)),
            (None, Some(error)) => lines.push(format!(
                "error: {} - {} ({})",
                error.code,
                error.message,
                serde_json::to_string(&error.details).unwrap_or_else(|_| "{}".to_string())
            )),
            (None, None) => lines.push("error: not_found".to_string()),
        }
        lines.push(String::new());
    }
    lines.push(format!(
        "summary: success={} failure={} status={}",
        result.success_count,
        result.failure_count,
        serde_json::to_value(result.status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
    ));
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

fn format_preview_frame(frame: &PreviewFrame) -> String {
    let mut text = format!(
        "label={} index={} frame_key={} empty={}",
        frame.label, frame.index, frame.frame_key, frame.empty
    );
    if let Some(time_ms) = frame.time_ms {
        text.push_str(&format!(" time_ms={time_ms}"));
    }
    text.push_str(&format!(
        " source_rect={} preview_rect={} fingerprint={} pixel_sha256={}",
        rect_str(&frame.source_rect),
        rect_str(&frame.preview_rect),
        frame.fingerprint,
        frame.pixel_sha256
    ));
    if let Some(source_file) = frame.source_file {
        text.push_str(&format!(" source_file={}", file_role_str(source_file)));
    }
    if frame.source_file_ordinal != 0 {
        text.push_str(&format!(
            " source_file_ordinal={}",
            frame.source_file_ordinal
        ));
    }
    if let Some(rotated) = frame.rotated {
        text.push_str(&format!(" rotated={rotated}"));
    }
    if let Some(trim) = frame.trim {
        text.push_str(&format!(" trim={}", rect_str(&trim)));
    }
    if let Some(source_size) = frame.source_size {
        text.push_str(&format!(
            " source_size={}x{}",
            source_size.width, source_size.height
        ));
    }
    if let Some(pivot) = frame.pivot {
        text.push_str(&format!(" pivot=({},{})", pivot.x, pivot.y));
    }
    text
}

fn format_preview_manifest(manifest: &PreviewManifest) -> String {
    let mut lines = vec![
        format!("preview_id: {}", manifest.preview_id),
        format!("kind: {}", preview_kind_str(manifest.kind)),
        format!("asset_id: {}", manifest.asset_id),
        format!("version_id: {}", manifest.version_id),
        format!("sequence: {}", manifest.sequence.as_deref().unwrap_or("-")),
        format!(
            "background: {}",
            preview_background_str(manifest.background)
        ),
        format!("size: {}x{}", manifest.width, manifest.height),
        format!(
            "processor: {} version={}",
            manifest.processor.id, manifest.processor.version
        ),
    ];
    for frame in &manifest.frames {
        lines.push(format_preview_frame(frame));
    }
    lines.join("\n")
}

fn get_previews(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let manifest_raw = config.call_value("previews.get", arguments.clone())?;
    let manifest: PreviewManifest = parse_result(manifest_raw)?;
    let read_raw = config.call_value(
        "previews.read",
        json!({ "preview_id": manifest.preview_id }),
    )?;
    let read: PreviewReadResult = parse_result(read_raw)?;
    let structured = json!({
        "preview": read.preview,
        "mime": read.mime,
        "byte_length": read.byte_length,
        "image_sha256": read.image_sha256,
    });
    let content = vec![
        text_block(format_preview_manifest(&read.preview)),
        image_block(read.data_base64.clone(), read.mime.clone()),
        resource_link(
            format!("shiori://preview/{}", read.preview.preview_id),
            format!("preview {}", read.preview.preview_id),
            "image/png".to_string(),
        ),
    ];
    Ok(ToolOutput {
        content,
        structured,
    })
}

fn decode_base64_standard(input: &str) -> Option<Vec<u8>> {
    let mut filtered: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if !filtered.len().is_multiple_of(4) {
        return None;
    }
    let decode_char = |byte: u8| -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut output = Vec::with_capacity(filtered.len() / 4 * 3);
    let chunks = filtered.len() / 4;
    for chunk_index in 0..chunks {
        let start = chunk_index * 4;
        let padding = filtered[start..start + 4]
            .iter()
            .filter(|byte| **byte == b'=')
            .count();
        if padding > 2 {
            return None;
        }
        if padding > 0 && chunk_index + 1 != chunks {
            return None;
        }
        let a = decode_char(filtered[start])?;
        let b = decode_char(filtered[start + 1])?;
        let c = if filtered[start + 2] == b'=' {
            0
        } else {
            decode_char(filtered[start + 2])?
        };
        let d = if filtered[start + 3] == b'=' {
            0
        } else {
            decode_char(filtered[start + 3])?
        };
        output.push((a << 2) | (b >> 4));
        if padding < 2 {
            output.push((b << 4) | (c >> 2));
        }
        if padding == 0 {
            output.push((c << 6) | d);
        }
    }
    filtered.clear();
    Some(output)
}

fn read_content(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("content.read", arguments.clone())?;
    let result: ContentReadResult = parse_result(raw)?;
    let role = file_role_str(result.file_role);
    let resource_uri = if result.ordinal == 0 {
        format!(
            "shiori://content/{}/{}/{}",
            result.asset_id, result.version_id, role
        )
    } else {
        format!(
            "shiori://content/{}/{}/{}/{}",
            result.asset_id, result.version_id, role, result.ordinal
        )
    };
    let full_file =
        result.offset == 0 && result.bytes_returned == result.total_size && !result.truncated;
    let inline_image = full_file && result.mime.starts_with("image/");
    let inline_text = if full_file && result.mime.starts_with("text/") {
        decode_base64_standard(&result.data_base64).and_then(|bytes| String::from_utf8(bytes).ok())
    } else {
        None
    };
    let inlined = inline_image || inline_text.is_some();
    let mut text = format!(
        "name: {}\nmime: {}\nsha256: {}\ntotal_size: {} bytes\nrange: offset={} bytes_returned={} truncated={}",
        result.name,
        result.mime,
        result.sha256,
        result.total_size,
        result.offset,
        result.bytes_returned,
        result.truncated
    );
    if !full_file {
        text.push_str(
            "\nthis response contains a byte range, not the complete file; bytes for this range are in structuredContent.data_base64",
        );
        if result.truncated {
            let next_offset = result.offset + result.bytes_returned;
            text.push_str(&format!(
                "; continue with offset={next_offset} and max_bytes (at most 16777216)"
            ));
        }
    } else if !inlined {
        text.push_str(
            "\nfile bytes are not inlined in content; they are in structuredContent.data_base64",
        );
    }
    let mut content = vec![text_block(text)];
    if inline_image {
        content.push(image_block(result.data_base64.clone(), result.mime.clone()));
    } else if let Some(text_content) = inline_text {
        content.push(text_block(text_content));
    }
    content.push(resource_link(
        resource_uri.clone(),
        result.name.clone(),
        result.mime.clone(),
    ));
    let mut structured = json!({
        "asset_id": result.asset_id,
        "version_id": result.version_id,
        "file_role": role,
        "ordinal": result.ordinal,
        "name": result.name,
        "mime": result.mime,
        "sha256": result.sha256,
        "total_size": result.total_size,
        "offset": result.offset,
        "bytes_returned": result.bytes_returned,
        "truncated": result.truncated,
        "encoding": "base64",
        "resource_uri": resource_uri,
    });
    if !inlined {
        structured["data_base64"] = json!(result.data_base64);
    }
    Ok(ToolOutput {
        content,
        structured,
    })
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

fn list_facets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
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

fn get_job(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("jobs.get", arguments.clone())?;
    let job: JobView = parse_result(raw.clone())?;
    let mut lines = vec![
        format!("job_id: {}", job.job_id),
        format!(
            "kind: {}",
            serde_json::to_value(job.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!(
            "status: {}",
            serde_json::to_value(job.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
        format!(
            "progress: {}/{}",
            job.progress.completed, job.progress.total
        ),
        format!("attempts: {}", job.attempts),
        format!(
            "owner: {} library_visible={}",
            match job.owner.kind {
                shiori_api::JobOwnerKind::Admin => "admin".to_string(),
                shiori_api::JobOwnerKind::Session =>
                    format!("session:{}", job.owner.session_id.as_deref().unwrap_or("")),
            },
            job.library_visible
        ),
    ];
    if let Some(result) = &job.result {
        match result {
            JobResult::ImportCommit(commit) => {
                lines.push(format!(
                    "result: import_commit draft_id={} success={} failure={}",
                    commit.draft_id, commit.success_count, commit.failure_count
                ));
                for item in &commit.items {
                    if item.ok {
                        lines.push(format!(
                            "  item[{}] {} ok asset_id={} version_id={}",
                            item.index,
                            item.source,
                            item.asset_id.as_deref().unwrap_or("-"),
                            item.version_id.as_deref().unwrap_or("-")
                        ));
                    } else {
                        let error = item
                            .error
                            .as_ref()
                            .map(|error| format!("{}: {}", error.code, error.message))
                            .unwrap_or_else(|| "unknown error".to_string());
                        lines.push(format!(
                            "  item[{}] {} failed: {error}",
                            item.index, item.source
                        ));
                    }
                }
            }
            JobResult::AnalysisBatch(batch) => {
                lines.push(format!(
                    "result: analysis_batch task_kind={} total={} succeeded={} failed={} waiting={} reused={}",
                    batch.task_kind.as_str(),
                    batch.counts.total,
                    batch.counts.succeeded,
                    batch.counts.failed,
                    batch.counts.waiting,
                    batch.counts.reused
                ));
                for item in &batch.items {
                    let mut parts = vec![format!("  unit {}@{}", item.asset_id, item.version_id)];
                    if let Some(frame_key) = &item.frame_key {
                        parts.push(format!("frame={frame_key}"));
                    }
                    parts.push(format!("status={}", item.status));
                    if let Some(wait_reason) = &item.wait_reason {
                        parts.push(format!("wait_reason={wait_reason}"));
                    }
                    if let Some(error) = &item.error {
                        parts.push(format!("error={}", error.reason));
                    }
                    if let Some(provider_id) = &item.provider_id {
                        parts.push(format!(
                            "provider={}:{}",
                            provider_id,
                            item.model.as_deref().unwrap_or("-")
                        ));
                    }
                    lines.push(parts.join(" "));
                }
                if batch.items_truncated {
                    lines.push("  items truncated to 200".to_string());
                }
            }
        }
    }
    if let Some(error) = &job.error {
        lines.push(format!("error: {}: {}", error.code, error.message));
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}
