//! `inspect_content`: formats, inspection, content units, read-unit and
//! content previews for non-raster asset classes.

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, ContentAuditionResult, ContentCapabilityView, ContentFormatsResult,
    ContentInspectResult, ContentModelSummary, ContentModelTextureView, ContentPreviewKind,
    ContentPreviewResult, ContentProfileView, ContentReadUnitResult, ContentTimedTimeline,
    ContentToolView, ContentUnitView, ContentUnitsPage, ErrorCode, MediaIndexStatusView,
    TimedTrackView,
};

use super::previews::{parse_model_selector, processor_ref_text};
use super::text::{
    class_str, compact_json, file_role_str, preview_kind_str, rational_text, single_line,
    timed_tools_text, timed_track_kind_str,
};
use super::{ToolOutput, text_block};
use crate::context::CallContext;
use crate::core_client::{CoreError, parse_result};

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

pub(super) fn inspect_content(
    ctx: &CallContext,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("");
    match action {
        "formats" => {
            let raw = ctx.call_value("content.formats", json!({}))?;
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
            let raw = ctx.call_value("content.inspect", params)?;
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
            let raw = ctx.call_value("content.units", params)?;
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
            let raw = ctx.call_value("content.read_unit", params)?;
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
            let raw = ctx.call_value("content.preview", params)?;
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
            let raw = ctx.call_value("content.audition", params)?;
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
