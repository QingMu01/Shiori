//! `tools/call` execution and content-block formatting for the read-only tool
//! set (docs/contracts/mcp.md §3).

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, AssetGetItemResult, AssetView, AssetsGetResult, BatchStatus,
    CandidateDeleteResult, CandidateItemView, CandidateSetListResult, CandidateSetSummary,
    CandidateSetView, CandidateUpdateMetadataResult, CandidatesPreviewResult, CapabilityTier,
    CollectionOperationKind, CollectionOperationStatus, CollectionsUpdateResult,
    ContentAuditionResult, ContentCapabilityView, ContentFormatsResult, ContentInspectResult,
    ContentModelSummary, ContentModelTextureView, ContentPreviewKind, ContentPreviewResult,
    ContentProfileView, ContentReadResult, ContentReadUnitResult, ContentTimedTimeline,
    ContentToolView, ContentUnitView, ContentUnitsPage, ErrorCode, ExportSubmitResult, FacetField,
    FacetsListResult, FileRole, FindSimilarResult, FrameStructureDiff, FrameStructureMode,
    FrameStructureSummary, HitReason, ImportCommitResult, ImportPlanResult, ImportWarning,
    JobCancelResult, JobResult, JobView, LifecycleBatchResult, LifecycleItemStatus,
    MediaIndexJobResult, MediaIndexStatusView, ModelPreviewMeta, ModelPreviewSelector,
    MoveAssetItemStatus, MoveAssetsResult, PlannedVersion, PreviewFrame, PreviewManifest,
    PreviewReadResult, PreviewsModelResult, PreviewsTimedResult, ProcessingState, ProcessorRef,
    Rational, Rect, ReplaceContentResult, RightsField, RightsFieldValue, RightsSource, RightsView,
    SearchCard, SearchResult, SessionCapabilities, SetFrameStructureResult,
    SetFrameStructureStatus, SimilarReferenceInfo, TechnicalFacts, TimedMatch, TimedPreviewMeta,
    TimedToolRef, TimedTrackKind, TimedTrackView, UpdateMetadataItemStatus, UpdateMetadataResult,
    VersionOrigin, VersionView,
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
        "update_metadata" => update_metadata(config, arguments),
        "update_collections" => update_collections(config, arguments),
        "import_assets" => import_assets(config, arguments),
        "replace_asset_content" => replace_asset_content(config, arguments),
        "set_frame_structure" => set_frame_structure(config, arguments),
        "move_assets" => move_assets(config, arguments),
        "delete_assets" => delete_assets(config, arguments),
        "restore_assets" => restore_assets(config, arguments),
        "export_assets" => export_assets(config, arguments),
        "find_similar" => find_similar(config, arguments),
        "manage_candidates" => manage_candidates(config, arguments),
        "cancel_job" => cancel_job(config, arguments),
        "get_capabilities" => get_capabilities(config, arguments),
        "get_rights" => get_rights(config, arguments),
        "inspect_content" => inspect_content(config, arguments),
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
        FileRole::Manifest => "manifest",
        FileRole::Subtitle => "subtitle",
        FileRole::Model => "model",
        FileRole::Material => "material",
        FileRole::Animation => "animation",
        FileRole::Motion => "motion",
        FileRole::Expression => "expression",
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
    format!(
        "{}:{} - {}",
        reason.kind.as_str(),
        reason.field,
        reason.detail
    )
}

fn rational_text(value: &Rational) -> String {
    format!("{}/{}", value.num, value.den)
}

fn timed_track_kind_str(kind: TimedTrackKind) -> &'static str {
    kind.as_str()
}

fn timed_track_text(track: &TimedTrackView) -> String {
    let mut text = format!(
        "track_id={} kind={} codec={} stream_index={} time_base={} start_pts={}",
        track.track_id,
        timed_track_kind_str(track.kind),
        track.codec,
        track.stream_index,
        rational_text(&track.time_base),
        track.start_pts
    );
    if let Some(duration_ms) = track.duration_ms {
        text.push_str(&format!(" duration_ms={duration_ms}"));
    }
    if let Some(frame_rate) = &track.frame_rate {
        text.push_str(&format!(" frame_rate={}", rational_text(frame_rate)));
    }
    if let (Some(width), Some(height)) = (track.width, track.height) {
        text.push_str(&format!(" size={width}x{height}"));
    }
    if let (Some(width), Some(height)) = (track.display_width, track.display_height) {
        text.push_str(&format!(" display={width}x{height}"));
    }
    if let Some(sar) = &track.sar {
        text.push_str(&format!(" sar={}", rational_text(sar)));
    }
    if let Some(rotation) = track.rotation {
        text.push_str(&format!(" rotation={rotation}"));
    }
    if let Some(language) = &track.language {
        text.push_str(&format!(" language={language}"));
    }
    text
}

fn timed_tools_text(tools: &[TimedToolRef]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(|tool| format!("{}@{}", tool.id, tool.version))
        .collect::<Vec<_>>()
        .join(",")
}

fn media_index_status_text(label: &str, index: &MediaIndexStatusView) -> String {
    let warnings = if index.warnings.is_empty() {
        "-".to_string()
    } else {
        index
            .warnings
            .iter()
            .map(|warning| warning.code.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "{label}: version_id={} status={} source_digest={} job_id={} tools=[{}] warnings=[{warnings}] checkpoints={} statistics={} updated_at={}",
        index.version_id,
        index.status,
        index.source_digest,
        index.job_id.as_deref().unwrap_or("-"),
        timed_tools_text(&index.tools),
        index.checkpoints.len(),
        compact_json(&index.statistics),
        index.updated_at
    )
}

fn format_timed_match(label: &str, timed: &TimedMatch) -> String {
    let mut line = format!(
        "{label}: track_id={} track_kind={} start_ms={} end_ms={} hit_basis={}",
        timed.track_id,
        timed_track_kind_str(timed.track_kind),
        timed.start_ms,
        timed.end_ms,
        timed.hit_basis.as_str()
    );
    if let Some(frame_key) = &timed.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(source_pts_ticks) = timed.source_pts_ticks {
        line.push_str(&format!(" source_pts_ticks={source_pts_ticks}"));
    }
    if let Some(time_base) = &timed.time_base {
        line.push_str(&format!(" time_base={}", rational_text(time_base)));
    }
    if let Some(unit_id) = &timed.unit_id {
        line.push_str(&format!(" unit_id={unit_id}"));
    }
    if let Some(similarity) = timed.similarity {
        line.push_str(&format!(" similarity={similarity}"));
    }
    line
}

fn format_timed_preview_meta(meta: &TimedPreviewMeta) -> Vec<String> {
    let spec = &meta.spec;
    let mut spec_line = format!(
        "timed_spec: start_ms={} end_ms={} sample_rate_hz={}",
        spec.start_ms,
        spec.end_ms,
        rational_text(&spec.sample_rate_hz)
    );
    if let Some(track_id) = &spec.track_id {
        spec_line.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(playback_fps) = &spec.playback_fps {
        spec_line.push_str(&format!(" playback_fps={}", rational_text(playback_fps)));
    }
    vec![
        format!(
            "timed: track_id={} time_base={} mapping_policy={} columns={} target_count={} extractor={}@{} tools=[{}]",
            meta.track_id,
            rational_text(&meta.time_base),
            meta.mapping_policy,
            meta.columns,
            meta.plan.target_count,
            meta.extractor.id,
            meta.extractor.version,
            timed_tools_text(&meta.tools)
        ),
        spec_line,
    ]
}

fn format_timed_timeline_lines(timeline: &ContentTimedTimeline, indent: &str) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "{indent}timed: duration_ms={} preview_via={} audition_via={} tracks={} timed_index={}",
        timeline
            .duration_ms
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string()),
        timeline.preview_via,
        timeline.audition_via,
        timeline.tracks.len(),
        timeline
            .timed_index
            .as_ref()
            .map(|index| index.status.as_str())
            .unwrap_or("-")
    ));
    for track in &timeline.tracks {
        lines.push(format!("{indent}{}", timed_track_text(track)));
    }
    if let Some(index) = &timeline.timed_index {
        lines.push(format!(
            "{indent}{}",
            media_index_status_text("timed_index", index)
        ));
    }
    for count in &timeline.unit_counts {
        lines.push(format!(
            "{indent}timed_unit_count: track_id={} kind={} count={}",
            count.track_id.as_deref().unwrap_or("-"),
            count.kind,
            count.count
        ));
    }
    lines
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

fn class_str(class: shiori_api::AssetClass) -> &'static str {
    match class {
        shiori_api::AssetClass::StaticImage => "static_image",
        shiori_api::AssetClass::FrameSequence => "frame_sequence",
        shiori_api::AssetClass::Document => "document",
        shiori_api::AssetClass::TimedMedia => "timed_media",
        shiori_api::AssetClass::Model => "model",
        shiori_api::AssetClass::Bundle => "bundle",
        shiori_api::AssetClass::Opaque => "opaque",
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

fn format_assets_get_text(result: &AssetsGetResult) -> String {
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
    lines.join("\n")
}

fn get_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    if let Some(candidate_set_id) = object.get("candidate_set_id").and_then(Value::as_str) {
        let raw_get = config.call_value(
            "candidates.get",
            json!({ "candidate_set_id": candidate_set_id, "include_assets": true }),
        )?;
        let view: CandidateSetView = parse_result(raw_get)?;
        let requested: Vec<u32> = match object.get("candidate_indexes").and_then(Value::as_array) {
            Some(indexes) => indexes
                .iter()
                .filter_map(Value::as_u64)
                .map(|value| value as u32)
                .collect(),
            None => view.items.iter().map(|item| item.index).collect(),
        };
        let mut items = Vec::with_capacity(requested.len());
        for index in requested {
            let Some(item) = view.items.iter().find(|item| item.index == index) else {
                return Err(CoreError::Api(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "candidate_item_not_found")
                        .with_detail("index", index),
                ));
            };
            let (ok, error, asset) = if let Some(asset) = item.asset.clone() {
                (true, None, Some(asset))
            } else {
                let reason = item
                    .state_reason
                    .clone()
                    .unwrap_or_else(|| "candidate_asset_missing".to_string());
                (
                    false,
                    Some(
                        ApiError::new(ErrorCode::NotFound, "resource not found")
                            .with_detail("reason", reason)
                            .with_detail("index", index),
                    ),
                    None,
                )
            };
            items.push(AssetGetItemResult {
                asset_id: item.asset_id.clone(),
                ok,
                error,
                asset,
                suggestions: None,
            });
        }
        let success_count = items.iter().filter(|item| item.ok).count() as u32;
        let failure_count = items.len() as u32 - success_count;
        let status = if failure_count == 0 {
            BatchStatus::Succeeded
        } else if success_count == 0 {
            BatchStatus::Failed
        } else {
            BatchStatus::Partial
        };
        let result = AssetsGetResult {
            items,
            success_count,
            failure_count,
            status,
        };
        let raw = serde_json::to_value(&result).unwrap_or(Value::Null);
        let text = format_assets_get_text(&result);
        return Ok(ToolOutput {
            content: vec![text_block(text)],
            structured: raw,
        });
    }
    let raw = config.call_value("assets.get", arguments.clone())?;
    let result: AssetsGetResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_assets_get_text(&result))],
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
    if let Some(target_time) = &frame.target_time {
        text.push_str(&format!(" target_time={}", rational_text(target_time)));
    }
    if let Some(target_time_ms) = frame.target_time_ms {
        text.push_str(&format!(" target_time_ms={target_time_ms}"));
    }
    if let Some(source_pts_ticks) = frame.source_pts_ticks {
        text.push_str(&format!(" source_pts_ticks={source_pts_ticks}"));
    }
    if let Some(source_pts_time_base) = &frame.source_pts_time_base {
        text.push_str(&format!(
            " source_pts_time_base={}",
            rational_text(source_pts_time_base)
        ));
    }
    if let Some(source_frame_key) = &frame.source_frame_key {
        text.push_str(&format!(" source_frame_key={source_frame_key}"));
    }
    if let Some(decode_index) = frame.decode_index {
        text.push_str(&format!(" decode_index={decode_index}"));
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
    if let Some(meta) = &manifest.timed {
        lines.extend(format_timed_preview_meta(meta));
    }
    if let Some(meta) = &manifest.model {
        lines.extend(format_model_preview_meta(meta));
    }
    for frame in &manifest.frames {
        lines.push(format_preview_frame(frame));
    }
    lines.join("\n")
}

fn processor_ref_text(processor: Option<&ProcessorRef>) -> String {
    processor
        .map(|processor| format!("{}@{}", processor.id, processor.version))
        .unwrap_or_else(|| "-".to_string())
}

fn format_model_preview_meta(meta: &ModelPreviewMeta) -> Vec<String> {
    let mut lines = vec![format!(
        "model: family={} renderer={}@{} primary_renderer={} fallback={} selector={}",
        meta.family,
        meta.renderer.id,
        meta.renderer.version,
        processor_ref_text(meta.primary_renderer.as_ref()),
        meta.fallback.as_deref().unwrap_or("-"),
        serde_json::to_string(&meta.selector).unwrap_or_else(|_| "{}".to_string())
    )];
    if !meta.views.is_empty() {
        lines.push(format!("model_views: {}", meta.views.join(",")));
    }
    if let Some(skin) = &meta.skin {
        lines.push(format!("model_skin: {skin}"));
    }
    if let Some(animation) = &meta.animation {
        lines.push(format!("model_animation: {animation}"));
    }
    if let Some(expression) = &meta.expression {
        lines.push(format!("model_expression: {expression}"));
    }
    if let Some(sample_ms) = meta.sample_ms {
        lines.push(format!("model_sample_ms: {sample_ms}"));
    }
    if !meta.labels.is_empty() {
        lines.push(format!("model_labels: {}", meta.labels.join(",")));
    }
    if !meta.warnings.is_empty() {
        lines.push(format!(
            "model_warnings: {}",
            meta.warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    lines
}

fn joined_or_dash(values: &[String]) -> String {
    if values.is_empty() {
        "-".to_string()
    } else {
        values.join(",")
    }
}

fn format_model_texture(texture: &ContentModelTextureView) -> String {
    let mut line = format!(
        "texture: file_role={} ordinal={} present={}",
        file_role_str(texture.file_role),
        texture.ordinal,
        texture.present
    );
    if let Some(relative_path) = &texture.relative_path {
        line.push_str(&format!(" relative_path={relative_path}"));
    }
    if let (Some(width), Some(height)) = (texture.width, texture.height) {
        line.push_str(&format!(" size={width}x{height}"));
    }
    line
}

fn format_model_summary_lines(prefix: &str, summary: &ContentModelSummary) -> Vec<String> {
    let render_state = &summary.render_state;
    let mut lines = vec![
        format!(
            "{prefix}: family={} format_id={} format_version={} readable={} renderable={}",
            summary.family,
            summary.format_id,
            summary.format_version.as_deref().unwrap_or("-"),
            summary.readable,
            summary.renderable
        ),
        format!(
            "{prefix}_render_state: available={} state={} renderer={} reason={} fallback={}",
            render_state.available,
            render_state.state,
            processor_ref_text(render_state.renderer.as_ref()),
            render_state.reason.as_deref().unwrap_or("-"),
            render_state.fallback.as_deref().unwrap_or("-")
        ),
        format!("{prefix}_statistics: {}", compact_json(&summary.statistics)),
        format!("{prefix}_materials: {}", joined_or_dash(&summary.materials)),
        format!("{prefix}_actions: {}", joined_or_dash(&summary.actions)),
        format!("{prefix}_skins: {}", joined_or_dash(&summary.skins)),
        format!(
            "{prefix}_expressions: {}",
            joined_or_dash(&summary.expressions)
        ),
        format!(
            "{prefix}_motion_groups: {}",
            joined_or_dash(&summary.motion_groups)
        ),
        format!("{prefix}_dependencies: {}", summary.dependencies.len()),
    ];
    for dependency in &summary.dependencies {
        let mut line = format!(
            "{prefix}_dependency: kind={} path={} present={}",
            dependency.kind, dependency.path, dependency.present
        );
        if let Some(role) = dependency.file_role {
            line.push_str(&format!(" file_role={}", file_role_str(role)));
        }
        if dependency.file_ordinal != 0 {
            line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
        }
        lines.push(line);
    }
    lines.push(format!("{prefix}_textures: {}", summary.textures.len()));
    for texture in &summary.textures {
        lines.push(format!("{prefix}_{}", format_model_texture(texture)));
    }
    lines
}

fn format_model_preview_refs(previews: &[shiori_api::ContentModelPreviewRef]) -> Vec<String> {
    let mut lines = vec![format!("model_previews: {}", previews.len())];
    for (index, preview) in previews.iter().enumerate() {
        lines.push(format!(
            "  [{index}] preview_id={} kind={} renderer={}@{} fallback={} selector={}",
            preview.preview_id,
            preview_kind_str(preview.kind),
            preview.renderer.id,
            preview.renderer.version,
            preview.fallback.as_deref().unwrap_or("-"),
            compact_json(&preview.selector)
        ));
    }
    lines
}

fn parse_model_selector(
    raw: Option<&Value>,
    field: &str,
) -> Result<ModelPreviewSelector, CoreError> {
    let Some(value) = raw else {
        return Ok(ModelPreviewSelector::default());
    };
    let Some(object) = value.as_object() else {
        return Err(CoreError::Api(
            ApiError::new(
                ErrorCode::InvalidRequest,
                "model selector must be an object",
            )
            .with_detail("field", field)
            .with_detail("reason", "invalid_type"),
        ));
    };
    let mut map = object.clone();
    if let Some(view) = map.remove("view") {
        if map.contains_key("views") {
            return Err(CoreError::Api(
                ApiError::new(
                    ErrorCode::InvalidRequest,
                    "view cannot be combined with views",
                )
                .with_detail("field", format!("{field}.view"))
                .with_detail("reason", "invalid_value"),
            ));
        }
        map.insert("views".to_string(), json!([view]));
    }
    if let Some(time_ms) = map.remove("time_ms") {
        if map.contains_key("sample_ms") {
            return Err(CoreError::Api(
                ApiError::new(
                    ErrorCode::InvalidRequest,
                    "time_ms cannot be combined with sample_ms",
                )
                .with_detail("field", format!("{field}.time_ms"))
                .with_detail("reason", "invalid_value"),
            ));
        }
        map.insert("sample_ms".to_string(), time_ms);
    }
    serde_json::from_value(Value::Object(map)).map_err(|error| {
        CoreError::Api(
            ApiError::new(
                ErrorCode::InvalidRequest,
                format!("invalid model preview selector: {error}"),
            )
            .with_detail("field", field)
            .with_detail("reason", "invalid_value"),
        )
    })
}

fn capability_tier_str(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::ReadOnly => "read_only",
        CapabilityTier::MetadataWrite => "metadata_write",
        CapabilityTier::FullContentWrite => "full_content_write",
    }
}

fn candidate_preview_metadata(result: &CandidatesPreviewResult) -> Value {
    let mut metadata = serde_json::to_value(result).unwrap_or(Value::Null);
    if let Some(object) = metadata.as_object_mut() {
        object.remove("preview");
    }
    metadata
}

fn get_previews(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    if object.get("kind").and_then(Value::as_str) == Some("model") || object.contains_key("model") {
        let mut params = Map::new();
        for key in ["asset_id", "version_id"] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        if object.contains_key("model") {
            let selector = parse_model_selector(object.get("model"), "model")?;
            let selector = serde_json::to_value(&selector).map_err(|error| {
                CoreError::Api(
                    ApiError::new(
                        ErrorCode::InvalidRequest,
                        format!("failed to encode model selector: {error}"),
                    )
                    .with_detail("field", "model")
                    .with_detail("reason", "invalid_value"),
                )
            })?;
            params.insert("selector".to_string(), selector);
        }
        let raw = config.call_value("previews.model", Value::Object(params))?;
        let result: PreviewsModelResult = parse_result(raw)?;
        let read_raw = config.call_value(
            "previews.read",
            json!({ "preview_id": result.preview.preview_id }),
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
        return Ok(ToolOutput {
            content,
            structured,
        });
    }
    if let Some(timed) = object.get("timed").and_then(Value::as_object) {
        let mut params = Map::new();
        for key in ["asset_id", "version_id", "kind", "columns", "background"] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        for key in ["track_id", "start_ms", "end_ms", "sample_rate_hz"] {
            if let Some(value) = timed.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        // playback_fps is accepted for schema symmetry with TimedSamplingSpec but
        // previews.timed does not consume it; Core only accepts preview params.
        let raw = config.call_value("previews.timed", Value::Object(params))?;
        let result: PreviewsTimedResult = parse_result(raw)?;
        let read_raw = config.call_value(
            "previews.read",
            json!({ "preview_id": result.preview.preview_id }),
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
        return Ok(ToolOutput {
            content,
            structured,
        });
    }
    if let Some(candidate_set_id) = object.get("candidate_set_id") {
        let mut params = Map::new();
        params.insert("candidate_set_id".to_string(), candidate_set_id.clone());
        if let Some(index) = object.get("candidate_index") {
            params.insert("index".to_string(), index.clone());
        }
        for key in ["kind", "sequence", "frame_key", "background", "columns"] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        let raw = config.call_value("candidates.preview", Value::Object(params))?;
        let result: CandidatesPreviewResult = parse_result(raw)?;
        let read_raw = config.call_value(
            "previews.read",
            json!({ "preview_id": result.preview.preview_id }),
        )?;
        let read: PreviewReadResult = parse_result(read_raw)?;
        let metadata = candidate_preview_metadata(&result);
        let mut text = format_candidate_preview_text(&result);
        text.push('\n');
        text.push_str(&format_preview_manifest(&read.preview));
        let structured = json!({
            "preview": read.preview,
            "mime": read.mime,
            "byte_length": read.byte_length,
            "image_sha256": read.image_sha256,
            "candidate": metadata,
        });
        let content = vec![
            text_block(text),
            image_block(read.data_base64.clone(), read.mime.clone()),
            resource_link(
                format!("shiori://preview/{}", read.preview.preview_id),
                format!("preview {}", read.preview.preview_id),
                "image/png".to_string(),
            ),
        ];
        return Ok(ToolOutput {
            content,
            structured,
        });
    }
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

fn format_media_index_job_text(result: &MediaIndexJobResult) -> String {
    let warnings = if result.warnings.is_empty() {
        "-".to_string()
    } else {
        result
            .warnings
            .iter()
            .map(|warning| warning.code.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut lines = vec![format!(
        "result: media_index asset_id={} version_id={} status={} source_digest={} stages={} warnings=[{warnings}] tool_missing={} checkpoints={} statistics={}",
        result.asset_id,
        result.version_id,
        result.status,
        result.source_digest,
        result.stages.len(),
        result.tool_missing,
        result.checkpoints.len(),
        compact_json(&result.statistics)
    )];
    for (index, stage) in result.stages.iter().enumerate() {
        let stage_warnings = if stage.warnings.is_empty() {
            "-".to_string()
        } else {
            stage
                .warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        };
        lines.push(format!(
            "  stage[{index}]: stage={} status={} units={} frames={} warnings=[{stage_warnings}]",
            stage.stage, stage.status, stage.units, stage.frames
        ));
    }
    for (index, checkpoint) in result.checkpoints.iter().enumerate() {
        let range = match (checkpoint.range_start_ms, checkpoint.range_end_ms) {
            (Some(start), Some(end)) => format!("{start}-{end}"),
            (Some(start), None) => format!("{start}-"),
            _ => "-".to_string(),
        };
        lines.push(format!(
            "  checkpoint[{index}]: key={} track_id={} stage={} range_ms={range} status={} digest={} updated_at={}",
            checkpoint.checkpoint_key,
            checkpoint.track_id.as_deref().unwrap_or("-"),
            checkpoint.stage,
            checkpoint.status,
            checkpoint.output_digest.as_deref().unwrap_or("-"),
            checkpoint.updated_at
        ));
    }
    lines.join("\n")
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
            JobResult::ExportAssets(result) => {
                lines.push(format!(
                    "result: export_assets delivery_id={} target_path={} manifest_sha256={} manifest_size_bytes={} success={} failure={} aborted={}",
                    result.delivery_id,
                    result.target_path,
                    result.manifest_sha256,
                    result.manifest_size_bytes,
                    result.success_count,
                    result.failure_count,
                    result.aborted
                ));
                for item in &result.items {
                    let mut line = format!(
                        "  item[{}] {}@{} {} status={} output_count={} output_bytes={}",
                        item.index,
                        item.asset_id,
                        item.version_id,
                        if item.ok { "ok" } else { "failed" },
                        item.status.as_str(),
                        item.output_count,
                        item.output_bytes
                    );
                    if let Some(error) = &item.error {
                        line.push_str(&format!(
                            " error={}: {}",
                            error.code.as_str(),
                            error_reason_or_message(error)
                        ));
                    }
                    lines.push(line);
                }
            }
            JobResult::SaveAs(result) => {
                lines.push(format!(
                    "result: save_as asset_id={} version_id={} asset_class={} source_asset_id={} source_version_id={} frame_count={} file_count={} created_blob_count={} total_bytes={}",
                    result.asset_id,
                    result.version_id,
                    class_str(result.asset_class),
                    result.source_asset_id,
                    result.source_version_id,
                    result.frame_count,
                    result.file_count,
                    result.created_blob_count,
                    result.total_bytes
                ));
            }
            JobResult::MediaIndex(result) => {
                lines.push(format_media_index_job_text(result));
            }
        }
    }
    if let Some(error) = &job.error {
        let mut line = format!("error: {}: {}", error.code, error.message);
        if let Some(reason) = error.details.get("reason").and_then(Value::as_str) {
            line.push_str(&format!(" reason={reason}"));
        }
        lines.push(line);
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

fn error_reason_or_message(error: &ApiError) -> String {
    error
        .details
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| error.message.clone())
}

fn update_status_str(status: UpdateMetadataItemStatus) -> &'static str {
    match status {
        UpdateMetadataItemStatus::Updated => "updated",
        UpdateMetadataItemStatus::Unchanged => "unchanged",
        UpdateMetadataItemStatus::WouldUpdate => "would_update",
        UpdateMetadataItemStatus::WouldUnchanged => "would_unchanged",
        UpdateMetadataItemStatus::Failed => "failed",
    }
}

fn format_update_metadata_text(result: &UpdateMetadataResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let revision = item
                .metadata_revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{index}] {} {} applied={} revision={revision}",
                item.asset_id,
                update_status_str(item.status),
                item.applied
            );
            if !item.changed_fields.is_empty() {
                line.push_str(&format!(" changed=[{}]", item.changed_fields.join(",")));
            }
            if !item.skipped_fields.is_empty() {
                line.push_str(&format!(" skipped=[{}]", item.skipped_fields.join(",")));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(" {code}: {}", error_reason_or_message(error)));
                    let current = error.details.get("current");
                    if code == "stale_revision" {
                        if let Some(revision) = current
                            .and_then(|current| current.get("metadata_revision"))
                            .and_then(Value::as_u64)
                        {
                            line.push_str(&format!(" current_revision={revision}"));
                        }
                    } else if code == "stale_version" {
                        if let Some(version_id) = current
                            .and_then(|current| current.get("current_version_id"))
                            .and_then(Value::as_str)
                        {
                            line.push_str(&format!(" current_version={version_id}"));
                        }
                    } else if error.details.get("reason").and_then(Value::as_str)
                        == Some("human_value_protected")
                        && let Some(fields) = error.details.get("fields").and_then(Value::as_array)
                    {
                        let fields = fields
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(",");
                        line.push_str(&format!(" fields=[{fields}]"));
                    }
                }
                None => line.push_str(" internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn update_metadata(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let Some(object) = arguments.as_object() else {
        return Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            "tool arguments must be an object",
        )));
    };
    let items = object
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(candidate_set_id) = object.get("candidate_set_id") {
        let mut params = Map::new();
        params.insert("candidate_set_id".to_string(), candidate_set_id.clone());
        for key in ["dry_run", "atomic", "approval_id"] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        let mapped_items: Vec<Value> = items
            .iter()
            .filter_map(Value::as_object)
            .map(|item| {
                let mut mapped = Map::new();
                if let Some(index) = item.get("index") {
                    mapped.insert("index".to_string(), index.clone());
                }
                if let Some(mode) = item.get("mode") {
                    mapped.insert("mode".to_string(), mode.clone());
                }
                if let Some(patch) = item.get("patch") {
                    mapped.insert("patch".to_string(), patch.clone());
                }
                Value::Object(mapped)
            })
            .collect();
        params.insert("items".to_string(), Value::Array(mapped_items));
        let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
        let raw = config.call_value_with_key(
            "candidates.update_metadata",
            Value::Object(params),
            idempotency_key,
        )?;
        let result: CandidateUpdateMetadataResult = parse_result(raw.clone())?;
        return Ok(ToolOutput {
            content: vec![text_block(format_candidate_update_metadata_text(&result))],
            structured: raw,
        });
    }
    let is_revert = items.iter().any(|item| item.get("revert_to").is_some());
    let mut params = Map::new();
    if let Some(dry_run) = object.get("dry_run") {
        params.insert("dry_run".to_string(), dry_run.clone());
    }
    if let Some(atomic) = object.get("atomic") {
        params.insert("atomic".to_string(), atomic.clone());
    }
    if let Some(approval_id) = object.get("approval_id") {
        params.insert("approval_id".to_string(), approval_id.clone());
    }
    let mapped_items: Vec<Value> = items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let mut mapped = Map::new();
            if let Some(asset_id) = item.get("asset_id") {
                mapped.insert("asset_id".to_string(), asset_id.clone());
            }
            if let Some(revision) = item.get("expected_metadata_revision") {
                mapped.insert("expected_metadata_revision".to_string(), revision.clone());
            }
            if is_revert {
                if let Some(to_revision) = item.get("revert_to") {
                    mapped.insert("to_revision".to_string(), to_revision.clone());
                }
                if let Some(fields) = item.get("fields") {
                    mapped.insert("fields".to_string(), fields.clone());
                }
            } else {
                if let Some(version) = item.get("expected_version") {
                    mapped.insert("expected_version".to_string(), version.clone());
                }
                if let Some(mode) = item.get("mode") {
                    mapped.insert("mode".to_string(), mode.clone());
                }
                if let Some(patch) = item.get("patch") {
                    mapped.insert("patch".to_string(), patch.clone());
                }
            }
            Value::Object(mapped)
        })
        .collect();
    params.insert("items".to_string(), Value::Array(mapped_items));
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let method = if is_revert {
        "assets.revert_metadata"
    } else {
        "assets.update_metadata"
    };
    let raw = config.call_value_with_key(method, Value::Object(params), idempotency_key)?;
    let result: UpdateMetadataResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_update_metadata_text(&result))],
        structured: raw,
    })
}

fn collection_op_kind_str(kind: CollectionOperationKind) -> &'static str {
    match kind {
        CollectionOperationKind::Create => "create",
        CollectionOperationKind::Rename => "rename",
        CollectionOperationKind::Delete => "delete",
        CollectionOperationKind::AddMembers => "add_members",
        CollectionOperationKind::RemoveMembers => "remove_members",
    }
}

fn collection_status_str(status: CollectionOperationStatus) -> &'static str {
    match status {
        CollectionOperationStatus::Applied => "applied",
        CollectionOperationStatus::Partial => "partial",
        CollectionOperationStatus::Unchanged => "unchanged",
        CollectionOperationStatus::WouldApply => "would_apply",
        CollectionOperationStatus::WouldUnchanged => "would_unchanged",
        CollectionOperationStatus::Failed => "failed",
    }
}

fn format_collections_update_text(result: &CollectionsUpdateResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for operation in &result.operations {
        let op = collection_op_kind_str(operation.op);
        if operation.ok {
            let revision = operation
                .revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{}] {op} {} {} revision={revision}",
                operation.index,
                operation.collection_id.as_deref().unwrap_or("-"),
                collection_status_str(operation.status)
            );
            if matches!(
                operation.op,
                CollectionOperationKind::AddMembers | CollectionOperationKind::RemoveMembers
            ) {
                line.push_str(&format!(
                    " added={} removed={} unchanged={}",
                    operation.added.len(),
                    operation.removed.len(),
                    operation.unchanged.len()
                ));
            }
            if !operation.failed.is_empty() {
                let failed = operation
                    .failed
                    .iter()
                    .map(|failure| format!("{}:{}", failure.asset_id, failure.error.code))
                    .collect::<Vec<_>>()
                    .join(",");
                line.push_str(&format!(" failed=[{failed}]"));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{}] {op} failed", operation.index);
            match &operation.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(" {code}: {}", error_reason_or_message(error)));
                    let name_exists = error.code == ErrorCode::Conflict
                        && error.details.get("reason").and_then(Value::as_str)
                            == Some("collection_name_exists");
                    if (name_exists || error.code == ErrorCode::StaleRevision)
                        && let Some(current) = error.details.get("current")
                    {
                        let name = current.get("name").and_then(Value::as_str).unwrap_or("-");
                        let revision = current
                            .get("revision")
                            .and_then(Value::as_u64)
                            .map(|revision| revision.to_string())
                            .unwrap_or_else(|| "-".to_string());
                        line.push_str(&format!(" current_name={name} current_revision={revision}"));
                    }
                }
                None => line.push_str(" internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn update_collections(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let Some(object) = arguments.as_object() else {
        return Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            "tool arguments must be an object",
        )));
    };
    let mut params = Map::new();
    if let Some(dry_run) = object.get("dry_run") {
        params.insert("dry_run".to_string(), dry_run.clone());
    }
    if let Some(atomic) = object.get("atomic") {
        params.insert("atomic".to_string(), atomic.clone());
    }
    if let Some(operations) = object.get("operations") {
        params.insert("operations".to_string(), operations.clone());
    }
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let raw =
        config.call_value_with_key("collections.update", Value::Object(params), idempotency_key)?;
    let result: CollectionsUpdateResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_collections_update_text(&result))],
        structured: raw,
    })
}

fn arguments_object(arguments: &Value) -> Result<&Map<String, Value>, CoreError> {
    arguments.as_object().ok_or_else(|| {
        CoreError::Api(
            ApiError::new(
                ErrorCode::InvalidRequest,
                "tool arguments must be an object",
            )
            .with_detail("field", "arguments")
            .with_detail("reason", "invalid_type"),
        )
    })
}

fn warning_codes(warnings: &[ImportWarning]) -> String {
    warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn format_warnings(warnings: &[ImportWarning]) -> String {
    format!("warnings=[{}]", warning_codes(warnings))
}

fn format_plan_summary(asset_class: AssetClass, summary: &FrameStructureSummary) -> String {
    format!(
        "class={} slots={} playback={} fps={} loop={}",
        class_str(asset_class),
        summary.slot_count,
        summary.playback_frame_count.unwrap_or(0),
        summary
            .fps
            .map(|fps| fps.to_string())
            .unwrap_or_else(|| "-".to_string()),
        summary
            .loop_play
            .map(|loop_play| loop_play.to_string())
            .unwrap_or_else(|| "-".to_string()),
    )
}

fn class_from_summary(summary: &FrameStructureSummary) -> AssetClass {
    match summary.mode {
        FrameStructureMode::Single => AssetClass::StaticImage,
        FrameStructureMode::Grid | FrameStructureMode::Explicit | FrameStructureMode::Files => {
            AssetClass::FrameSequence
        }
        FrameStructureMode::None => AssetClass::Opaque,
    }
}

fn version_origin_str(origin: VersionOrigin) -> &'static str {
    match origin {
        VersionOrigin::Import => "import",
        VersionOrigin::ReplaceContent => "replace_content",
        VersionOrigin::Restore => "restore",
        VersionOrigin::StructureUpdate => "structure_update",
    }
}

fn format_planned_version(plan: &PlannedVersion) -> String {
    format!(
        "plan: {}",
        format_plan_summary(plan.asset_class, &plan.frame_structure_summary)
    )
}

fn format_version_summary(version: &VersionView) -> String {
    format!(
        "version: version_id={} version_number={} origin={} {}",
        version.version_id,
        version.version_number,
        version_origin_str(version.origin),
        format_plan_summary(
            class_from_summary(&version.frame_structure_summary),
            &version.frame_structure_summary
        )
    )
}

fn format_import_plan_text(result: &ImportPlanResult) -> String {
    let mut lines = vec![format!(
        "phase=planned status={} success={} failure={} draft_id={} expires_at={}",
        result.status.as_str(),
        result.success_count,
        result.failure_count,
        result.draft_id,
        result.expires_at
    )];
    for item in &result.items {
        if item.ok {
            let mut line = format!("[{}] {} ok", item.index, item.source);
            if let Some(draft) = &item.draft {
                line.push_str(&format!(
                    " class={} slots={} playback={} placement={}",
                    class_str(draft.asset_class),
                    draft.frame_structure_summary.slot_count,
                    draft
                        .frame_structure_summary
                        .playback_frame_count
                        .unwrap_or(0),
                    draft.placement.path
                ));
                if !draft.draft_previews.is_empty() {
                    let previews = draft
                        .draft_previews
                        .iter()
                        .map(|preview| {
                            format!(
                                "preview_id={} kind={} background={}",
                                preview.preview_id,
                                preview_kind_str(preview.kind),
                                preview_background_str(preview.background)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    line.push_str(&format!(" previews=[{previews}]"));
                }
            }
            if !item.warnings.is_empty() {
                line.push_str(&format!(" warnings=[{}]", warning_codes(&item.warnings)));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{}] {} failed", item.index, item.source);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn format_import_queued_text(job_id: &str, draft_id: &str, status: &str) -> String {
    format!(
        "phase=queued job_id={job_id} draft_id={draft_id} status={status}\nuse get_job with job_id={job_id} to check progress and per-item results"
    )
}

fn import_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    if let Some(draft_id) = object.get("draft_id").and_then(Value::as_str) {
        let raw_commit = config.call_value_with_key(
            "assets.import.commit",
            json!({ "draft_id": draft_id }),
            idempotency_key,
        )?;
        let commit: ImportCommitResult = parse_result(raw_commit.clone())?;
        let text =
            format_import_queued_text(&commit.job_id, &commit.draft_id, commit.status.as_str());
        return Ok(ToolOutput {
            content: vec![text_block(text)],
            structured: json!({ "phase": "queued", "commit": raw_commit }),
        });
    }
    let mut plan_params = Map::new();
    for key in ["root_id", "upload_id", "manifest", "preview_options"] {
        if let Some(value) = object.get(key) {
            plan_params.insert(key.to_string(), value.clone());
        }
    }
    let raw_plan = config.call_value_with_key(
        "assets.import.plan",
        Value::Object(plan_params),
        idempotency_key,
    )?;
    let plan: ImportPlanResult = parse_result(raw_plan.clone())?;
    let dry_run = object
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if dry_run {
        return Ok(ToolOutput {
            content: vec![text_block(format_import_plan_text(&plan))],
            structured: json!({ "phase": "planned", "plan": raw_plan }),
        });
    }
    let raw_commit = config.call_value_with_key(
        "assets.import.commit",
        json!({ "draft_id": plan.draft_id }),
        idempotency_key,
    )?;
    let commit: ImportCommitResult = parse_result(raw_commit.clone())?;
    let text = format_import_queued_text(&commit.job_id, &commit.draft_id, commit.status.as_str());
    Ok(ToolOutput {
        content: vec![text_block(text)],
        structured: json!({ "phase": "queued", "commit": raw_commit }),
    })
}

fn format_replace_content_text(
    result: &ReplaceContentResult,
    reused_frame_structure: Option<bool>,
) -> String {
    let mut first = format!(
        "asset_id={} dry_run={} applied={} previous_version_id={} current_version_id={}",
        result.asset_id,
        result.dry_run,
        result.applied,
        result.previous_version_id,
        result.current_version_id
    );
    if let Some(new_version_id) = &result.new_version_id {
        first.push_str(&format!(" new_version_id={new_version_id}"));
    }
    if let Some(reused) = reused_frame_structure {
        first.push_str(&format!(" reused_frame_structure={reused}"));
    }
    let mut lines = vec![first];
    if let Some(plan) = &result.plan {
        lines.push(format_planned_version(plan));
    } else if let Some(version) = &result.version {
        lines.push(format_version_summary(version));
    }
    lines.push(format_warnings(&result.warnings));
    lines.join("\n")
}

fn replace_asset_content(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let reused_frame_structure = object.get("reuse_frame_structure").and_then(Value::as_bool);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key(
        "assets.replace_content",
        Value::Object(params),
        idempotency_key,
    )?;
    let result: ReplaceContentResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_replace_content_text(
            &result,
            reused_frame_structure,
        ))],
        structured: raw,
    })
}

fn set_frame_structure_status_str(status: SetFrameStructureStatus) -> &'static str {
    match status {
        SetFrameStructureStatus::Updated => "updated",
        SetFrameStructureStatus::WouldUpdate => "would_update",
        SetFrameStructureStatus::Unchanged => "unchanged",
        SetFrameStructureStatus::WouldUnchanged => "would_unchanged",
    }
}

fn format_frame_structure_diff(diff: &FrameStructureDiff) -> String {
    let frames_changed = diff
        .frames_changed
        .iter()
        .map(|change| format!("{}:{}", change.frame_key, change.fields.join(",")))
        .collect::<Vec<_>>()
        .join("; ");
    let sequences_changed = diff
        .sequences_changed
        .iter()
        .map(|change| format!("{}:{}", change.name, change.fields.join(",")))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "diff: changed={} mode_changed={} grid_changed={} frame_keys_added=[{}] frame_keys_removed=[{}] frames_reordered={} frames_changed=[{frames_changed}] sequences_added=[{}] sequences_removed=[{}] sequences_changed=[{sequences_changed}]",
        diff.changed,
        diff.mode_changed,
        diff.grid_changed,
        diff.frame_keys_added.join(","),
        diff.frame_keys_removed.join(","),
        diff.frames_reordered,
        diff.sequences_added.join(","),
        diff.sequences_removed.join(","),
    )
}

fn format_set_frame_structure_text(result: &SetFrameStructureResult) -> String {
    let mut first = format!(
        "asset_id={} dry_run={} applied={} changed={} status={} previous_version_id={} current_version_id={}",
        result.asset_id,
        result.dry_run,
        result.applied,
        result.changed,
        set_frame_structure_status_str(result.status),
        result.previous_version_id,
        result.current_version_id
    );
    if let Some(new_version_id) = &result.new_version_id {
        first.push_str(&format!(" new_version_id={new_version_id}"));
    }
    let mut lines = vec![first, format_frame_structure_diff(&result.diff)];
    if let Some(plan) = &result.plan {
        lines.push(format_planned_version(plan));
    } else if let Some(version) = &result.version {
        lines.push(format_version_summary(version));
    }
    lines.push(format_warnings(&result.warnings));
    lines.join("\n")
}

fn set_frame_structure(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key(
        "assets.set_frame_structure",
        Value::Object(params),
        idempotency_key,
    )?;
    let result: SetFrameStructureResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_set_frame_structure_text(&result))],
        structured: raw,
    })
}

fn move_status_str(status: MoveAssetItemStatus) -> &'static str {
    match status {
        MoveAssetItemStatus::Moved => "moved",
        MoveAssetItemStatus::WouldMove => "would_move",
        MoveAssetItemStatus::Unchanged => "unchanged",
        MoveAssetItemStatus::WouldUnchanged => "would_unchanged",
        MoveAssetItemStatus::Failed => "failed",
    }
}

fn format_move_assets_text(result: &MoveAssetsResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} status={} success={} failure={}",
        result.dry_run,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let placement = item
                .placement
                .as_ref()
                .map(|placement| placement.path.as_str())
                .unwrap_or("-");
            lines.push(format!(
                "[{index}] {} {} placement={placement}",
                item.asset_id,
                move_status_str(item.status)
            ));
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => {
                    line.push_str(&format!(
                        " error: {}: {}",
                        error.code.as_str(),
                        error_reason_or_message(error)
                    ));
                    if error.code == ErrorCode::Conflict {
                        match error.details.get("reason").and_then(Value::as_str) {
                            Some("placement_conflict") => {
                                if let Some(current_asset_id) = error
                                    .details
                                    .get("current_asset_id")
                                    .and_then(Value::as_str)
                                {
                                    line.push_str(&format!(" current_asset_id={current_asset_id}"));
                                }
                            }
                            Some("placement_changed") => {
                                if let Some(path) = error
                                    .details
                                    .get("current")
                                    .and_then(|current| current.get("placement"))
                                    .and_then(|placement| placement.get("path"))
                                    .and_then(Value::as_str)
                                {
                                    line.push_str(&format!(" current_placement={path}"));
                                }
                            }
                            _ => {}
                        }
                    } else if error.code == ErrorCode::StaleVersion
                        && let Some(version_id) = error
                            .details
                            .get("current")
                            .and_then(|current| current.get("current_version_id"))
                            .and_then(Value::as_str)
                    {
                        line.push_str(&format!(" current_version={version_id}"));
                    }
                }
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn move_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key("assets.move", Value::Object(params), idempotency_key)?;
    let result: MoveAssetsResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_move_assets_text(&result))],
        structured: raw,
    })
}

fn lifecycle_status_str(status: LifecycleItemStatus) -> &'static str {
    match status {
        LifecycleItemStatus::Trashed => "trashed",
        LifecycleItemStatus::WouldTrash => "would_trash",
        LifecycleItemStatus::Restored => "restored",
        LifecycleItemStatus::WouldRestore => "would_restore",
        LifecycleItemStatus::Unchanged => "unchanged",
        LifecycleItemStatus::Failed => "failed",
    }
}

fn format_lifecycle_summary(result: &LifecycleBatchResult) -> String {
    format!(
        "dry_run={} status={} success={} failure={}",
        result.dry_run,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )
}

fn format_trash_assets_text(result: &LifecycleBatchResult) -> String {
    let mut summary = format_lifecycle_summary(result);
    if result.approval_required == Some(true) {
        summary.push_str(" approval_required=true");
        if let Some(action) = &result.approval_action {
            summary.push_str(&format!(" approval_action={action}"));
        }
        if let Some(policy) = &result.policy {
            summary.push_str(&format!(" policy={policy}"));
        }
        if let Some(threshold) = result.threshold {
            summary.push_str(&format!(" threshold={threshold}"));
        }
        if let Some(planned) = result.planned_changes {
            summary.push_str(&format!(" planned_changes={planned}"));
        }
        if let Some(digest) = &result.preview_digest {
            summary.push_str(&format!(" preview_digest={digest}"));
        }
    }
    let mut lines = vec![summary];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let mut line = format!(
                "[{index}] {} {}",
                item.asset_id,
                lifecycle_status_str(item.status)
            );
            if item.changed
                && let Some(purge_after) = &item.purge_after
            {
                line.push_str(&format!(" purge_after={purge_after}"));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn delete_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw = config.call_value_with_key("assets.trash", Value::Object(params), idempotency_key)?;
    let result: LifecycleBatchResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_trash_assets_text(&result))],
        structured: raw,
    })
}

fn format_restore_assets_text(result: &LifecycleBatchResult) -> String {
    let mut lines = vec![format_lifecycle_summary(result)];
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let mut line = format!(
                "[{index}] {} {}",
                item.asset_id,
                lifecycle_status_str(item.status)
            );
            if let Some(placement) = &item.placement {
                line.push_str(&format!(" placement={}", placement.path));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{index}] {} failed", item.asset_id);
            match &item.error {
                Some(error) => line.push_str(&format!(
                    " error: {}: {}",
                    error.code.as_str(),
                    error_reason_or_message(error)
                )),
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn restore_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw =
        config.call_value_with_key("assets.restore", Value::Object(params), idempotency_key)?;
    let result: LifecycleBatchResult = parse_result(raw.clone())?;
    Ok(ToolOutput {
        content: vec![text_block(format_restore_assets_text(&result))],
        structured: raw,
    })
}

fn export_assets(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    let mut params = object.clone();
    params.remove("idempotency_key");
    let raw =
        config.call_value_with_key("assets.export", Value::Object(params), idempotency_key)?;
    let result: ExportSubmitResult = parse_result(raw.clone())?;
    let output_count: u32 = result.items.iter().map(|item| item.output_count).sum();
    let timed_mode = arguments
        .get("spec")
        .and_then(|spec| spec.get("mode"))
        .and_then(Value::as_str)
        == Some("timed_frames");
    let mode_text = if timed_mode {
        format!(" mode=timed_frames timed_frames={output_count}")
    } else {
        String::new()
    };
    let text = format!(
        "phase=queued job_id={} delivery_id={} target_path={} processor={}@{} items={} output_count={}{mode_text}\nartifacts are not published yet; use get_job to query progress, delivery status and per-item results",
        result.job_id,
        result.delivery_id,
        result.target_path,
        result.processor.id,
        result.processor.version,
        result.items.len(),
        output_count
    );
    Ok(ToolOutput {
        content: vec![text_block(text)],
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

fn find_similar(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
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

fn format_candidate_item(item: &CandidateItemView) -> String {
    let mut line = format!(
        "[{}] {} version={} item_id={} state={} available={} captured_revision={}",
        item.index,
        item.asset_id,
        item.version_id,
        item.item_id,
        item.state.as_str(),
        item.available,
        item.metadata_revision
    );
    if let Some(sequence_name) = &item.sequence_name {
        line.push_str(&format!(" sequence={sequence_name}"));
    }
    if let Some(frame_key) = &item.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(state_reason) = &item.state_reason {
        line.push_str(&format!(" reason={state_reason}"));
    }
    if let Some(current_version_id) = &item.current_version_id {
        line.push_str(&format!(" current_version={current_version_id}"));
    }
    if let Some(hint) = &item.hint {
        line.push_str(&format!(" hint={hint}"));
    }
    line
}

fn format_candidate_set_text(view: &CandidateSetView) -> String {
    let mut lines = vec![
        format!("candidate_set_id: {}", view.candidate_set_id),
        format!("name: {}", view.name.as_deref().unwrap_or("-")),
        format!(
            "owner_kind: {} owner_session_id: {}",
            view.owner_kind.as_str(),
            view.owner_session_id.as_deref().unwrap_or("-")
        ),
        format!(
            "revision: {} capacity: {} count: {} valid: {} invalid: {}",
            view.revision, view.capacity, view.count, view.valid_count, view.invalid_count
        ),
        format!(
            "created_at: {} updated_at: {} expires_at: {}",
            view.created_at, view.updated_at, view.expires_at
        ),
    ];
    for item in &view.items {
        lines.push(format_candidate_item(item));
    }
    lines.join("\n")
}

fn format_candidate_summary(set: &CandidateSetSummary) -> String {
    format!(
        "{} name={} owner={} session={} revision={} capacity={} count={} valid={} invalid={} expires_at={}",
        set.candidate_set_id,
        set.name.as_deref().unwrap_or("-"),
        set.owner_kind.as_str(),
        set.owner_session_id.as_deref().unwrap_or("-"),
        set.revision,
        set.capacity,
        set.count,
        set.valid_count,
        set.invalid_count,
        set.expires_at
    )
}

fn format_candidate_preview_text(result: &CandidatesPreviewResult) -> String {
    let mut lines = vec![
        format!("candidate_set_id: {}", result.candidate_set_id),
        format!("index: {}", result.index),
        format!("item_id: {}", result.item_id),
        format!("asset_id: {}", result.asset_id),
        format!("version_id: {}", result.version_id),
        format!("state: {}", result.state.as_str()),
    ];
    if let Some(sequence_name) = &result.sequence_name {
        lines.push(format!("sequence: {sequence_name}"));
    }
    if let Some(frame_key) = &result.frame_key {
        lines.push(format!("frame_key: {frame_key}"));
    }
    if let Some(state_reason) = &result.state_reason {
        lines.push(format!("state_reason: {state_reason}"));
    }
    if let Some(current_version_id) = &result.current_version_id {
        lines.push(format!("current_version_id: {current_version_id}"));
    }
    if let Some(hint) = &result.hint {
        lines.push(format!("hint: {hint}"));
    }
    lines.join("\n")
}

fn format_candidate_update_metadata_text(result: &CandidateUpdateMetadataResult) -> String {
    let mut lines = vec![format!(
        "dry_run={} atomic={} status={} success={} failure={}",
        result.dry_run,
        result.atomic,
        result.status.as_str(),
        result.success_count,
        result.failure_count
    )];
    for item in &result.items {
        if item.ok {
            let revision = item
                .metadata_revision
                .map(|revision| revision.to_string())
                .unwrap_or_else(|| "-".to_string());
            let mut line = format!(
                "[{}] {} {} applied={} revision={revision}",
                item.index,
                item.asset_id,
                update_status_str(item.status),
                item.applied
            );
            if !item.changed_fields.is_empty() {
                line.push_str(&format!(" changed=[{}]", item.changed_fields.join(",")));
            }
            if !item.skipped_fields.is_empty() {
                line.push_str(&format!(" skipped=[{}]", item.skipped_fields.join(",")));
            }
            lines.push(line);
        } else {
            let mut line = format!("[{}] {} failed", item.index, item.asset_id);
            match &item.error {
                Some(error) => {
                    let code = error.code.as_str();
                    line.push_str(&format!(
                        " error: {code}: {}",
                        error_reason_or_message(error)
                    ));
                    let current = error.details.get("current");
                    if code == "stale_revision"
                        && let Some(revision) = current
                            .and_then(|current| current.get("metadata_revision"))
                            .and_then(Value::as_u64)
                    {
                        line.push_str(&format!(" current_revision={revision}"));
                    } else if code == "stale_version"
                        && let Some(version_id) = current
                            .and_then(|current| current.get("current_version_id"))
                            .and_then(Value::as_str)
                    {
                        line.push_str(&format!(" current_version={version_id}"));
                    }
                }
                None => line.push_str(" error: internal: error"),
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn manage_candidates(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let object = arguments_object(arguments)?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let idempotency_key = object.get("idempotency_key").and_then(Value::as_str);
    match action {
        "create" => {
            let mut params = Map::new();
            for key in ["name", "capacity", "ttl_seconds", "items"] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value_with_key(
                "candidates.create",
                Value::Object(params),
                idempotency_key,
            )?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "get" => {
            let mut params = Map::new();
            params.insert(
                "candidate_set_id".to_string(),
                object
                    .get("candidate_set_id")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            if let Some(include_assets) = object.get("include_assets") {
                params.insert("include_assets".to_string(), include_assets.clone());
            }
            let raw = config.call_value("candidates.get", Value::Object(params))?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "update" => {
            let mut params = Map::new();
            for key in [
                "candidate_set_id",
                "expected_revision",
                "name",
                "capacity",
                "ttl_seconds",
                "mode",
                "items",
            ] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value_with_key(
                "candidates.update",
                Value::Object(params),
                idempotency_key,
            )?;
            let view: CandidateSetView = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_candidate_set_text(&view))],
                structured: raw,
            })
        }
        "delete" => {
            let params = json!({
                "candidate_set_id": object.get("candidate_set_id").cloned().unwrap_or(Value::Null),
            });
            let raw = config.call_value_with_key("candidates.delete", params, idempotency_key)?;
            let result: CandidateDeleteResult = parse_result(raw.clone())?;
            let text = format!(
                "candidate_set_id={} deleted={}",
                result.candidate_set_id, result.deleted
            );
            Ok(ToolOutput {
                content: vec![text_block(text)],
                structured: raw,
            })
        }
        "list" => {
            let mut params = Map::new();
            if let Some(include_assets) = object.get("include_assets") {
                params.insert("include_assets".to_string(), include_assets.clone());
            }
            let raw = config.call_value("candidates.list", Value::Object(params))?;
            let result: CandidateSetListResult = parse_result(raw.clone())?;
            let mut lines = vec![format!("candidate_sets: {}", result.sets.len())];
            for set in &result.sets {
                lines.push(format_candidate_summary(set));
            }
            Ok(ToolOutput {
                content: vec![text_block(lines.join("\n"))],
                structured: raw,
            })
        }
        "preview" => {
            let mut params = Map::new();
            for key in [
                "candidate_set_id",
                "index",
                "kind",
                "sequence",
                "frame_key",
                "background",
                "columns",
            ] {
                if let Some(value) = object.get(key) {
                    params.insert(key.to_string(), value.clone());
                }
            }
            let raw = config.call_value("candidates.preview", Value::Object(params))?;
            let result: CandidatesPreviewResult = parse_result(raw.clone())?;
            let read_raw = config.call_value(
                "previews.read",
                json!({ "preview_id": result.preview.preview_id }),
            )?;
            let read: PreviewReadResult = parse_result(read_raw)?;
            let mut text = format_candidate_preview_text(&result);
            text.push('\n');
            text.push_str(&format_preview_manifest(&read.preview));
            text.push_str(&format!(
                "\npng: {} bytes sha256={}",
                read.byte_length, read.image_sha256
            ));
            let content = vec![
                text_block(text),
                image_block(read.data_base64.clone(), read.mime.clone()),
                resource_link(
                    format!("shiori://preview/{}", read.preview.preview_id),
                    format!("preview {}", read.preview.preview_id),
                    "image/png".to_string(),
                ),
            ];
            Ok(ToolOutput {
                content,
                structured: raw,
            })
        }
        _ => Err(CoreError::Api(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("unknown manage_candidates action `{action}`"),
        ))),
    }
}

fn cancel_job(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("jobs.cancel", arguments.clone())?;
    let result: JobCancelResult = parse_result(raw.clone())?;
    let mut lines = vec![
        format!("job_id: {}", result.job_id),
        format!("kind: {}", result.kind.as_str()),
        format!("cancel_outcome: {}", result.cancel_outcome.as_str()),
        format!(
            "status: {} previous_status: {} cancelled: {}",
            result.status.as_str(),
            result.previous_status.as_str(),
            result.cancelled
        ),
        format!("message: {}", result.message),
    ];
    if let Some(reason) = &result.reason {
        lines.push(format!("reason: {reason}"));
    }
    if result.published_outputs.is_empty() {
        lines.push("published_outputs: none".to_string());
    } else {
        lines.push(format!(
            "published_outputs: {}",
            result.published_outputs.len()
        ));
        for (index, output) in result.published_outputs.iter().enumerate() {
            lines.push(format!(
                "  [{index}] kind={} id={} status={} summary={}",
                output.kind, output.id, output.status, output.summary
            ));
        }
    }
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured: raw,
    })
}

fn get_capabilities(config: &CoreConfig, _arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("session.capabilities", json!({}))?;
    let capabilities: SessionCapabilities = parse_result(raw.clone())?;
    let tier = capabilities
        .effective_tier
        .unwrap_or(CapabilityTier::ReadOnly);
    let visible_tools = crate::schema::visible_tool_names(tier);
    let mut structured = raw;
    if let Some(object) = structured.as_object_mut() {
        object.insert("visible_tools".to_string(), json!(visible_tools));
    }
    let tier_text = capabilities
        .effective_tier
        .map(capability_tier_str)
        .unwrap_or("admin");
    let mut lines = vec![
        format!("is_admin: {}", capabilities.is_admin),
        format!(
            "principal: {}:{}",
            serde_json::to_value(capabilities.principal.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default(),
            capabilities.principal.id
        ),
        format!("effective_tier: {tier_text}"),
        format!("library_id: {}", capabilities.library_id),
    ];
    if let Some(session) = &capabilities.session {
        lines.push(format!(
            "session_id: {} status: {} expires_at: {} never_expires: {}",
            session.session_id,
            serde_json::to_value(session.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default(),
            session.expires_at,
            session.never_expires
        ));
    }
    lines.push(format!(
        "job_scope: view={} cancel={}",
        serde_json::to_value(capabilities.job_scope.view)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        serde_json::to_value(capabilities.job_scope.cancel)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
    ));
    lines.push(format!(
        "candidate_sets: max_sets={} capacity={}..{} default_capacity={} ttl_seconds={}..{} default_ttl_seconds={}",
        capabilities.candidate_sets.max_sets,
        capabilities.candidate_sets.min_capacity,
        capabilities.candidate_sets.max_capacity,
        capabilities.candidate_sets.default_capacity,
        capabilities.candidate_sets.min_ttl_seconds,
        capabilities.candidate_sets.max_ttl_seconds,
        capabilities.candidate_sets.default_ttl_seconds,
    ));
    lines.push(format!("visible_tools: {}", visible_tools.join(",")));
    lines.push(format!(
        "allowed_methods_count: {}",
        capabilities.allowed_methods.len()
    ));
    Ok(ToolOutput {
        content: vec![text_block(lines.join("\n"))],
        structured,
    })
}

fn serde_enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn format_rights_field_value(value: &RightsFieldValue) -> String {
    if !value.known {
        return "unknown".to_string();
    }
    match value.value.as_deref() {
        Some(text) if !text.is_empty() => format!("known value={text}"),
        _ => "known value=-".to_string(),
    }
}

fn format_rights_source(source: &RightsSource) -> String {
    let mut parts = vec![format!("kind={}", serde_enum_text(&source.kind))];
    if let Some(kind) = &source.principal_kind {
        parts.push(format!("principal_kind={}", serde_enum_text(kind)));
    }
    if let Some(id) = &source.principal_id {
        parts.push(format!("principal_id={id}"));
    }
    if let Some(session_id) = &source.session_id {
        parts.push(format!("session_id={session_id}"));
    }
    if let Some(adapter) = &source.adapter {
        parts.push(format!("adapter={adapter}"));
    }
    parts.push(format!("written_at={}", source.written_at));
    if let Some(reason) = &source.reason {
        parts.push(format!("reason={reason}"));
    }
    if let Some(policy) = &source.policy {
        parts.push(format!("policy={policy}"));
    }
    if let Some(batch_id) = &source.batch_id {
        parts.push(format!("batch_id={batch_id}"));
    }
    parts.join(" ")
}

fn format_rights_view_text(view: &RightsView) -> String {
    let mut lines = vec![
        format!("asset_id: {}", view.asset_id),
        format!("revision: {}", view.revision),
        format!("status: {}", view.status.as_str()),
    ];
    let mut field_lines = Vec::new();
    for field in RightsField::ALL {
        let name = field.as_str();
        if let Some(value) = view.fields.get(name) {
            field_lines.push(format!("  {name}: {}", format_rights_field_value(value)));
        }
    }
    if field_lines.is_empty() {
        lines.push("fields: none readable".to_string());
    } else {
        lines.push(format!("fields: {}", field_lines.len()));
        lines.extend(field_lines);
    }
    if view.field_sources.is_empty() {
        lines.push("field_sources: none".to_string());
    } else {
        lines.push(format!("field_sources: {}", view.field_sources.len()));
        for field in RightsField::ALL {
            if let Some(source) = view.field_sources.get(field.as_str()) {
                lines.push(format!(
                    "  {}: {}",
                    field.as_str(),
                    format_rights_source(source)
                ));
            }
        }
    }
    match &view.history {
        None => lines.push("history: not requested".to_string()),
        Some(history) if history.is_empty() => lines.push("history: none".to_string()),
        Some(history) => {
            lines.push(format!("history: {}", history.len()));
            for entry in history {
                lines.push(format!(
                    "  revision {} at {} source=[{}] changes={}",
                    entry.revision,
                    entry.at,
                    format_rights_source(&entry.source),
                    entry.changes.len()
                ));
                for change in &entry.changes {
                    lines.push(format!(
                        "    {}: {} -> {}",
                        change.field,
                        format_rights_field_value(&change.before),
                        format_rights_field_value(&change.after)
                    ));
                }
            }
        }
    }
    lines.join("\n")
}

fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn single_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

fn content_parse_state_str(state: shiori_api::ContentParseState) -> &'static str {
    state.as_str()
}

fn content_preview_state_str(state: shiori_api::ContentPreviewState) -> &'static str {
    state.as_str()
}

fn content_preview_kind_str(kind: ContentPreviewKind) -> &'static str {
    match kind {
        ContentPreviewKind::DocumentText => "document_text",
        ContentPreviewKind::Table => "table",
        ContentPreviewKind::Subtitles => "subtitles",
        ContentPreviewKind::ArchiveEntries => "archive_entries",
        ContentPreviewKind::TimedTimeline => "timed_timeline",
        ContentPreviewKind::Model => "model",
        ContentPreviewKind::Unsupported => "unsupported",
    }
}

fn format_content_tool(tool: &ContentToolView) -> String {
    let mut text = format!(
        "{} required={} available={}",
        tool.id, tool.required, tool.available
    );
    if let Some(version) = &tool.version {
        text.push_str(&format!(" version={version}"));
    }
    text
}

fn format_content_tools(tools: &[ContentToolView]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(format_content_tool)
        .collect::<Vec<_>>()
        .join("; ")
}

fn format_content_capability(capability: &ContentCapabilityView) -> String {
    format!(
        "supported={} asset_class={} format_id={} format_version={} subtype={} parse_state={} preview_state={} supported_versions=[{}] preview_via={} tools=[{}] limitations=[{}] message={}",
        capability.supported,
        class_str(capability.asset_class),
        capability.format_id,
        capability.format_version.as_deref().unwrap_or("-"),
        capability.subtype.as_deref().unwrap_or("-"),
        content_parse_state_str(capability.parse_state),
        content_preview_state_str(capability.preview_state),
        capability.supported_versions.join(","),
        capability.preview_via.as_deref().unwrap_or("-"),
        format_content_tools(&capability.tools),
        capability.limitations.join("; "),
        capability.message
    )
}

fn format_content_profile(profile: &ContentProfileView) -> String {
    let mut text = format!(
        "format_id: {}\nformat_version: {}\nsubtype: {}\nparser: {}@{}",
        profile.format_id,
        profile.format_version.as_deref().unwrap_or("-"),
        profile.subtype.as_deref().unwrap_or("-"),
        profile.parser_id,
        profile.parser_version
    );
    text.push_str(&format!(
        "\nparse_state: {}\npreview_state: {}\nstatistics: {}\nwarnings: {}\ntools: {}",
        content_parse_state_str(profile.parse_state),
        content_preview_state_str(profile.preview_state),
        compact_json(&profile.statistics),
        if profile.warnings.is_empty() {
            "-".to_string()
        } else {
            profile
                .warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        },
        format_content_tools(&profile.tools)
    ));
    if profile.dependencies.is_empty() {
        text.push_str("\ndependencies: -");
    } else {
        for dependency in &profile.dependencies {
            let mut line = format!(
                "\ndependency: kind={} path={} present={}",
                dependency.kind, dependency.path, dependency.present
            );
            if let Some(role) = dependency.file_role {
                line.push_str(&format!(" file_role={}", file_role_str(role)));
            }
            if dependency.file_ordinal != 0 {
                line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
            }
            text.push_str(&line);
        }
    }
    text
}

fn format_content_unit(index: usize, unit: &ContentUnitView) -> String {
    let mut line = format!(
        "[{index}] unit_id={} kind={} order_index={} file_role={} text_length={} locator={}",
        unit.unit_id,
        unit.kind,
        unit.order_index,
        file_role_str(unit.file_role),
        unit.text_length,
        compact_json(&unit.locator)
    );
    if unit.ordinal != 0 {
        line.push_str(&format!(" ordinal={}", unit.ordinal));
    }
    if let Some(relative_path) = &unit.relative_path {
        line.push_str(&format!(" relative_path={relative_path}"));
    }
    if let Some(preview) = &unit.text_preview {
        line.push_str(&format!(" text_preview={}", single_line(preview)));
    }
    if let Some(text_sha256) = &unit.text_sha256 {
        line.push_str(&format!(" text_sha256={text_sha256}"));
    }
    if let Some(track_id) = &unit.track_id {
        line.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(start_ms) = unit.start_ms {
        line.push_str(&format!(" start_ms={start_ms}"));
    }
    if let Some(end_ms) = unit.end_ms {
        line.push_str(&format!(" end_ms={end_ms}"));
    }
    line
}

fn format_content_units_page(page: &ContentUnitsPage, indent: &str) -> String {
    let mut lines = vec![format!(
        "{indent}units: asset_id={} version_id={} total={} returned={} has_more={} next_cursor={}",
        page.asset_id,
        page.version_id,
        page.total,
        page.items.len(),
        page.has_more,
        page.next_cursor.as_deref().unwrap_or("-")
    )];
    for (index, unit) in page.items.iter().enumerate() {
        lines.push(format!("{indent}{}", format_content_unit(index, unit)));
    }
    lines.join("\n")
}

fn format_content_renderers(renderers: &[shiori_api::ContentRendererInfo]) -> String {
    if renderers.is_empty() {
        return "-".to_string();
    }
    renderers
        .iter()
        .map(|renderer| {
            let mut line = format!(
                "{}@{} subtype={} available={}",
                renderer.id, renderer.version, renderer.asset_subtype, renderer.available
            );
            if let Some(fallback) = &renderer.fallback {
                line.push_str(&format!(" fallback={fallback}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn format_content_formats_text(result: &ContentFormatsResult) -> String {
    let mut lines = vec![format!(
        "formats: {}\nasset_classes: {}",
        result.formats.len(),
        result.asset_classes.len()
    )];
    for format in &result.formats {
        lines.push(format!(
            "format: format_id={} display_name={} class={} subtype={} supported_versions=[{}] extensions=[{}] mime_types=[{}] parser={}@{} capabilities=parse:{},preview:{},frames:{},locations:{},export_source:{} tools=[{}] renderers=[{}] limitations=[{}]",
            format.format_id,
            single_line(&format.display_name),
            class_str(format.asset_class),
            format.subtype.as_deref().unwrap_or("-"),
            format.supported_versions.join(","),
            format.extensions.join(","),
            format.mime_types.join(","),
            format.parser.id,
            format.parser.version,
            format.capabilities.parse,
            format.capabilities.preview,
            format.capabilities.frames,
            format.capabilities.locations,
            format.capabilities.export_source,
            format_content_tools(&format.tools),
            format_content_renderers(&format.renderers),
            format.limitations.join("; ")
        ));
    }
    for class in &result.asset_classes {
        lines.push(format!(
            "class: class_id={} label={} supported={} frame_based={} formats=[{}] description={}",
            class.class_id,
            single_line(&class.label),
            class.supported,
            class.frame_based,
            class.formats.join(","),
            single_line(&class.description)
        ));
    }
    lines.join("\n")
}

fn format_content_inspect_text(result: &ContentInspectResult) -> String {
    let mut lines = vec![
        format!("asset_id: {}", result.asset_id),
        format!("version_id: {}", result.version_id),
        format!(
            "capability: {}",
            format_content_capability(&result.capability)
        ),
        format!(
            "profile: {}",
            format_content_profile(&result.profile).replace('\n', "\n  ")
        ),
        format!(
            "units_summary: total={} text_units={} kinds={}",
            result.units_summary.total,
            result.units_summary.text_units,
            if result.units_summary.kinds.is_empty() {
                "-".to_string()
            } else {
                result
                    .units_summary
                    .kinds
                    .iter()
                    .map(|(kind, count)| format!("{kind}:{count}"))
                    .collect::<Vec<_>>()
                    .join(",")
            }
        ),
    ];
    if !result.tracks.is_empty() {
        lines.push(format!("tracks: {}", result.tracks.len()));
        for track in &result.tracks {
            lines.push(format!("  {}", timed_track_text(track)));
        }
    }
    if let Some(index) = &result.timed_index {
        lines.push(media_index_status_text("timed_index", index));
    }
    if let Some(model) = &result.model {
        lines.extend(format_model_summary_lines("model", model));
    }
    if let Some(page) = &result.units {
        lines.push(format_content_units_page(page, ""));
    }
    lines.join("\n")
}

fn format_content_units_text(page: &ContentUnitsPage) -> String {
    format_content_units_page(page, "")
}

fn format_content_read_unit_text(result: &ContentReadUnitResult) -> String {
    let mut lines = vec![
        format!("asset_id: {}", result.asset_id),
        format!("version_id: {}", result.version_id),
        format!("unit_id: {}", result.unit_id),
        format!("kind: {}", result.kind),
        format!("locator: {}", compact_json(&result.locator)),
        format!("file_role: {}", file_role_str(result.file_role)),
    ];
    if result.ordinal != 0 {
        lines.push(format!("ordinal: {}", result.ordinal));
    }
    if let Some(relative_path) = &result.relative_path {
        lines.push(format!("relative_path: {relative_path}"));
    }
    lines.push(format!(
        "offset: {}\nchars_returned: {}\ntotal_chars: {}\ntruncated: {}\ntext_sha256: {}",
        result.offset,
        result.chars_returned,
        result.total_chars,
        result.truncated,
        result.text_sha256.as_deref().unwrap_or("-")
    ));
    let mut text = lines.join("\n");
    text.push_str("\ntext:\n");
    text.push_str(&result.text);
    text
}

fn format_content_preview_text(result: &ContentPreviewResult) -> String {
    let mut lines = vec![
        format!("asset_id: {}", result.asset_id),
        format!("version_id: {}", result.version_id),
        format!(
            "format_id: {}\nsubtype: {}\nparse_state: {}\npreview_state: {}\nkind: {}\ntitle: {}\ntruncated: {}",
            result.format_id,
            result.subtype.as_deref().unwrap_or("-"),
            content_parse_state_str(result.parse_state),
            content_preview_state_str(result.preview_state),
            content_preview_kind_str(result.kind),
            result
                .title
                .as_deref()
                .map(single_line)
                .unwrap_or_else(|| "-".to_string()),
            result.truncated
        ),
        format!(
            "warnings: {}",
            if result.warnings.is_empty() {
                "-".to_string()
            } else {
                result
                    .warnings
                    .iter()
                    .map(|warning| warning.code.clone())
                    .collect::<Vec<_>>()
                    .join(",")
            }
        ),
        format!(
            "capability: {}",
            format_content_capability(&result.capability)
        ),
    ];
    if let Some(text) = &result.text {
        lines.push(format!("text: {}", single_line(text)));
    }
    lines.push(format!("blocks: {}", result.blocks.len()));
    for (index, block) in result.blocks.iter().enumerate() {
        let mut line = format!(
            "  [{index}] kind={} locator={} text={}",
            block.kind,
            compact_json(&block.locator),
            single_line(&block.text)
        );
        if let Some(unit_id) = &block.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        if let Some(page) = block.page {
            line.push_str(&format!(" page={page}"));
        }
        lines.push(line);
    }
    lines.push(format!("sheets: {}", result.sheets.len()));
    for (index, sheet) in result.sheets.iter().enumerate() {
        lines.push(format!(
            "  [{index}] name={} columns={} rows={} truncated={}",
            single_line(&sheet.name),
            sheet.columns,
            sheet.rows.len(),
            sheet.truncated
        ));
        for (row_index, row) in sheet.rows.iter().enumerate() {
            lines.push(format!(
                "    row[{row_index}]: {}",
                row.iter()
                    .map(|cell| single_line(cell))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
    }
    lines.push(format!("cues: {}", result.cues.len()));
    for (index, cue) in result.cues.iter().enumerate() {
        let mut line = format!(
            "  [{index}] start_ms={} end_ms={} locator={} text={}",
            cue.start_ms,
            cue.end_ms,
            compact_json(&cue.locator),
            single_line(&cue.text)
        );
        if let Some(unit_id) = &cue.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        lines.push(line);
    }
    lines.push(format!("entries: {}", result.entries.len()));
    for (index, entry) in result.entries.iter().enumerate() {
        let mut line = format!(
            "  [{index}] path={} directory={} size_bytes={}",
            single_line(&entry.path),
            entry.directory,
            entry.size_bytes
        );
        if let Some(compressed_size) = entry.compressed_size {
            line.push_str(&format!(" compressed_size={compressed_size}"));
        }
        if let Some(compression) = &entry.compression {
            line.push_str(&format!(" compression={compression}"));
        }
        if let Some(text) = &entry.text {
            line.push_str(&format!(" text={}", single_line(text)));
        }
        lines.push(line);
    }
    if let Some(timeline) = &result.timed {
        lines.extend(format_timed_timeline_lines(timeline, ""));
    }
    if let Some(model) = &result.model {
        lines.extend(format_model_summary_lines("model", &model.summary));
        lines.extend(format_model_preview_refs(&model.previews));
    }
    lines.join("\n")
}

fn action_params(arguments: &Value, keys: &[&str]) -> Value {
    let mut params = Map::new();
    if let Some(object) = arguments.as_object() {
        for key in keys {
            if let Some(value) = object.get(*key) {
                params.insert((*key).to_string(), value.clone());
            }
        }
    }
    Value::Object(params)
}

fn inspect_content(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("");
    match action {
        "formats" => {
            let raw = config.call_value("content.formats", json!({}))?;
            let result: ContentFormatsResult = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_content_formats_text(&result))],
                structured: raw,
            })
        }
        "inspect" => {
            let params = action_params(
                arguments,
                &[
                    "asset_id",
                    "version_id",
                    "include_units",
                    "units_limit",
                    "units_cursor",
                ],
            );
            let raw = config.call_value("content.inspect", params)?;
            let result: ContentInspectResult = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_content_inspect_text(&result))],
                structured: raw,
            })
        }
        "units" => {
            let params = action_params(
                arguments,
                &["asset_id", "version_id", "kind", "limit", "cursor"],
            );
            let raw = config.call_value("content.units", params)?;
            let result: ContentUnitsPage = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_content_units_text(&result))],
                structured: raw,
            })
        }
        "read_unit" => {
            let params = action_params(
                arguments,
                &["asset_id", "version_id", "unit_id", "offset", "max_chars"],
            );
            let raw = config.call_value("content.read_unit", params)?;
            let result: ContentReadUnitResult = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_content_read_unit_text(&result))],
                structured: raw,
            })
        }
        "preview" => {
            let mut params = action_params(
                arguments,
                &[
                    "asset_id",
                    "version_id",
                    "unit_id",
                    "page",
                    "time_ms",
                    "max_chars",
                    "limit",
                    "kind",
                ],
            );
            if arguments.get("selector").is_some() {
                let selector = parse_model_selector(arguments.get("selector"), "selector")?;
                let selector = serde_json::to_value(&selector).map_err(|error| {
                    CoreError::Api(
                        ApiError::new(
                            ErrorCode::InvalidRequest,
                            format!("failed to encode model selector: {error}"),
                        )
                        .with_detail("field", "selector")
                        .with_detail("reason", "invalid_value"),
                    )
                })?;
                if let Some(object) = params.as_object_mut() {
                    object.insert("selector".to_string(), selector);
                }
            }
            let raw = config.call_value("content.preview", params)?;
            let result: ContentPreviewResult = parse_result(raw.clone())?;
            Ok(ToolOutput {
                content: vec![text_block(format_content_preview_text(&result))],
                structured: raw,
            })
        }
        "audition" => {
            let params = action_params(
                arguments,
                &[
                    "asset_id",
                    "version_id",
                    "track_id",
                    "start_ms",
                    "end_ms",
                    "duration_ms",
                    "sample_rate_hz",
                    "channels",
                    "inline",
                ],
            );
            let raw = config.call_value("content.audition", params)?;
            let result: ContentAuditionResult = parse_result(raw.clone())?;
            let mut text = format!(
                "asset_id: {}\nversion_id: {}\ntrack_id: {}\nformat: {} mime: {} sample_rate_hz: {} channels: {}\nstart_ms: {} end_ms: {} duration_ms: {}\nbyte_length: {} sha256: {}\ncache_key: {}\nprocessor: {}@{}\ntools: [{}]",
                result.asset_id,
                result.version_id,
                result.track_id,
                result.format,
                result.mime,
                result.sample_rate_hz,
                result.channels,
                result.start_ms,
                result.end_ms,
                result.duration_ms,
                result.byte_length,
                result.sha256,
                result.cache_key,
                result.processor.id,
                result.processor.version,
                timed_tools_text(&result.tools)
            );
            if result.data_base64.is_some() {
                text.push_str(&format!(
                    "\naudio bytes ({}, {} bytes, base64) are in structuredContent.data_base64 and are not echoed in text; request inline=false for metadata and cache_key only",
                    result.mime, result.byte_length
                ));
            } else {
                text.push_str("\naudio bytes omitted (inline=false); reuse the same request to read the cached clip");
            }
            Ok(ToolOutput {
                content: vec![text_block(text)],
                structured: raw,
            })
        }
        _ => Err(CoreError::Api(
            ApiError::new(ErrorCode::InvalidRequest, "unknown inspect_content action")
                .with_detail("field", "action")
                .with_detail("reason", "invalid_value"),
        )),
    }
}

fn get_rights(config: &CoreConfig, arguments: &Value) -> Result<ToolOutput, CoreError> {
    let raw = config.call_value("assets.rights.get", arguments.clone())?;
    let view: RightsView = parse_result(raw.clone())?;
    let text = format_rights_view_text(&view);
    Ok(ToolOutput {
        content: vec![text_block(text)],
        structured: raw,
    })
}
