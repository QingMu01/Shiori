//! `shiori content formats|inspect|units|read-unit|preview|audition` and `shiori media index`.

use std::path::Path;

use serde_json::Value;
use shiori_api::{
    ContentAuditionParams, ContentAuditionResult, ContentCapabilityView, ContentFormatsResult,
    ContentInspectParams, ContentInspectResult, ContentModelSummary, ContentModelTextureView,
    ContentParseState, ContentPreviewKind, ContentPreviewParams, ContentPreviewResult,
    ContentPreviewState, ContentProfileView, ContentReadUnitParams, ContentReadUnitResult,
    ContentToolView, ContentUnitView, ContentUnitsPage, ContentUnitsParams, MediaIndexSubmitParams,
    ModelPreviewMeta, ModelPreviewSelector,
};

use super::args::{ContentCommands, MediaCommands, MediaIndexCommands};
use super::export::wait_for_terminal_job;
use super::import::{decode_base64_std, parse_preview_background, write_local_file};
use super::jobs::print_job_human;
use super::preview::{
    print_timed_index_status, print_timed_timeline, timed_tools_text, timed_track_text,
};
use super::session::{asset_class_name, preview_kind_name};
use super::{CliError, admin_client, client_error_message, load_json_or_file, print_json};

fn content_parse_state_name(state: ContentParseState) -> &'static str {
    state.as_str()
}

fn content_preview_state_name(state: ContentPreviewState) -> &'static str {
    state.as_str()
}

fn content_preview_kind_name(kind: ContentPreviewKind) -> &'static str {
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

pub(crate) fn content_compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn processor_ref_text(processor: Option<&shiori_api::ProcessorRef>) -> String {
    processor
        .map(|processor| format!("{}@{}", processor.id, processor.version))
        .unwrap_or_else(|| "-".to_string())
}

fn content_renderers_text(renderers: &[shiori_api::ContentRendererInfo]) -> String {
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

fn joined_or_dash(values: &[String]) -> String {
    if values.is_empty() {
        "-".to_string()
    } else {
        values.join(",")
    }
}

pub(crate) fn model_preview_meta_lines(meta: &ModelPreviewMeta) -> Vec<String> {
    let mut lines = vec![format!(
        "Model: family={} renderer={}@{} primary_renderer={} fallback={} selector={}",
        meta.family,
        meta.renderer.id,
        meta.renderer.version,
        processor_ref_text(meta.primary_renderer.as_ref()),
        meta.fallback.as_deref().unwrap_or("-"),
        content_compact_json(&serde_json::to_value(&meta.selector).unwrap_or(Value::Null))
    )];
    if !meta.views.is_empty() {
        lines.push(format!("  views: {}", meta.views.join(",")));
    }
    if let Some(skin) = &meta.skin {
        lines.push(format!("  skin: {skin}"));
    }
    if let Some(animation) = &meta.animation {
        lines.push(format!("  animation: {animation}"));
    }
    if let Some(expression) = &meta.expression {
        lines.push(format!("  expression: {expression}"));
    }
    if let Some(sample_ms) = meta.sample_ms {
        lines.push(format!("  sample_ms: {sample_ms}"));
    }
    if !meta.labels.is_empty() {
        lines.push(format!("  labels: {}", meta.labels.join(",")));
    }
    if !meta.warnings.is_empty() {
        lines.push(format!(
            "  warnings: {}",
            meta.warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    lines
}

fn model_texture_line(texture: &ContentModelTextureView) -> String {
    let mut line = format!(
        "  texture: role={} ordinal={} present={}",
        content_file_role_name(texture.file_role),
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

fn model_summary_lines(summary: &ContentModelSummary) -> Vec<String> {
    let render_state = &summary.render_state;
    let mut lines = vec![
        format!(
            "  family={} format_id={} format_version={} readable={} renderable={}",
            summary.family,
            summary.format_id,
            summary.format_version.as_deref().unwrap_or("-"),
            summary.readable,
            summary.renderable
        ),
        format!(
            "  render_state: available={} state={} renderer={} reason={} fallback={}",
            render_state.available,
            render_state.state,
            processor_ref_text(render_state.renderer.as_ref()),
            render_state.reason.as_deref().unwrap_or("-"),
            render_state.fallback.as_deref().unwrap_or("-")
        ),
        format!(
            "  statistics: {}",
            content_compact_json(&summary.statistics)
        ),
        format!("  materials: {}", joined_or_dash(&summary.materials)),
        format!("  actions: {}", joined_or_dash(&summary.actions)),
        format!("  skins: {}", joined_or_dash(&summary.skins)),
        format!("  expressions: {}", joined_or_dash(&summary.expressions)),
        format!(
            "  motion_groups: {}",
            joined_or_dash(&summary.motion_groups)
        ),
        format!("  dependencies: {}", summary.dependencies.len()),
    ];
    for dependency in &summary.dependencies {
        let mut line = format!(
            "    dependency: kind={} path={} present={}",
            dependency.kind, dependency.path, dependency.present
        );
        if let Some(role) = dependency.file_role {
            line.push_str(&format!(" file_role={}", content_file_role_name(role)));
        }
        if dependency.file_ordinal != 0 {
            line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
        }
        lines.push(line);
    }
    lines.push(format!("  textures: {}", summary.textures.len()));
    for texture in &summary.textures {
        lines.push(model_texture_line(texture));
    }
    lines
}

fn parse_content_preview_kind(value: &str) -> Result<ContentPreviewKind, CliError> {
    match value {
        "document_text" => Ok(ContentPreviewKind::DocumentText),
        "table" => Ok(ContentPreviewKind::Table),
        "subtitles" => Ok(ContentPreviewKind::Subtitles),
        "archive_entries" => Ok(ContentPreviewKind::ArchiveEntries),
        "timed_timeline" => Ok(ContentPreviewKind::TimedTimeline),
        "model" => Ok(ContentPreviewKind::Model),
        "unsupported" => Ok(ContentPreviewKind::Unsupported),
        other => Err(CliError::with_code(
            format!("invalid content preview kind `{other}`"),
            2,
        )),
    }
}

pub(crate) fn content_single_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

pub(crate) fn content_file_role_name(role: shiori_api::FileRole) -> &'static str {
    match role {
        shiori_api::FileRole::Primary => "primary",
        shiori_api::FileRole::Attachment => "attachment",
        shiori_api::FileRole::AtlasMetadata => "atlas_metadata",
        shiori_api::FileRole::Texture => "texture",
        shiori_api::FileRole::Skeleton => "skeleton",
        shiori_api::FileRole::Other => "other",
        shiori_api::FileRole::Manifest => "manifest",
        shiori_api::FileRole::Subtitle => "subtitle",
        shiori_api::FileRole::Model => "model",
        shiori_api::FileRole::Material => "material",
        shiori_api::FileRole::Animation => "animation",
        shiori_api::FileRole::Motion => "motion",
        shiori_api::FileRole::Expression => "expression",
    }
}

fn content_tool_text(tool: &ContentToolView) -> String {
    let mut text = format!(
        "{} required={} available={}",
        tool.id, tool.required, tool.available
    );
    if let Some(version) = &tool.version {
        text.push_str(&format!(" version={version}"));
    }
    text
}

fn content_tools_text(tools: &[ContentToolView]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(content_tool_text)
        .collect::<Vec<_>>()
        .join("; ")
}

fn content_capability_text(capability: &ContentCapabilityView) -> String {
    format!(
        "supported={} asset_class={} format_id={} format_version={} subtype={} parse_state={} preview_state={} supported_versions=[{}] preview_via={} tools=[{}] limitations=[{}] message={}",
        capability.supported,
        asset_class_name(capability.asset_class),
        capability.format_id,
        capability.format_version.as_deref().unwrap_or("-"),
        capability.subtype.as_deref().unwrap_or("-"),
        content_parse_state_name(capability.parse_state),
        content_preview_state_name(capability.preview_state),
        capability.supported_versions.join(","),
        capability.preview_via.as_deref().unwrap_or("-"),
        content_tools_text(&capability.tools),
        capability.limitations.join("; "),
        capability.message
    )
}

fn content_profile_lines(profile: &ContentProfileView) -> Vec<String> {
    let mut lines = vec![
        format!("  format_id: {}", profile.format_id),
        format!(
            "  format_version: {}",
            profile.format_version.as_deref().unwrap_or("-")
        ),
        format!("  subtype: {}", profile.subtype.as_deref().unwrap_or("-")),
        format!("  parser: {}@{}", profile.parser_id, profile.parser_version),
        format!(
            "  parse_state: {}",
            content_parse_state_name(profile.parse_state)
        ),
        format!(
            "  preview_state: {}",
            content_preview_state_name(profile.preview_state)
        ),
        format!(
            "  statistics: {}",
            content_compact_json(&profile.statistics)
        ),
        format!(
            "  warnings: {}",
            if profile.warnings.is_empty() {
                "-".to_string()
            } else {
                profile
                    .warnings
                    .iter()
                    .map(|warning| warning.code.clone())
                    .collect::<Vec<_>>()
                    .join(",")
            }
        ),
        format!("  tools: {}", content_tools_text(&profile.tools)),
    ];
    if profile.dependencies.is_empty() {
        lines.push("  dependencies: -".to_string());
    } else {
        for dependency in &profile.dependencies {
            let mut line = format!(
                "  dependency: kind={} path={} present={}",
                dependency.kind, dependency.path, dependency.present
            );
            if let Some(role) = dependency.file_role {
                line.push_str(&format!(" file_role={}", content_file_role_name(role)));
            }
            if dependency.file_ordinal != 0 {
                line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
            }
            lines.push(line);
        }
    }
    lines
}

fn content_unit_line(index: usize, unit: &ContentUnitView) -> String {
    let mut line = format!(
        "[{index}] unit_id={} kind={} order_index={} file_role={} text_length={} locator={}",
        unit.unit_id,
        unit.kind,
        unit.order_index,
        content_file_role_name(unit.file_role),
        unit.text_length,
        content_compact_json(&unit.locator)
    );
    if unit.ordinal != 0 {
        line.push_str(&format!(" ordinal={}", unit.ordinal));
    }
    if let Some(relative_path) = &unit.relative_path {
        line.push_str(&format!(" relative_path={relative_path}"));
    }
    if let Some(preview) = &unit.text_preview {
        line.push_str(&format!(" text_preview={}", content_single_line(preview)));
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

fn print_content_units_page(page: &ContentUnitsPage) {
    println!("Asset: {}", page.asset_id);
    println!("Version: {}", page.version_id);
    println!(
        "Units: total={} returned={} has_more={} next_cursor={}",
        page.total,
        page.items.len(),
        page.has_more,
        page.next_cursor.as_deref().unwrap_or("-")
    );
    for (index, unit) in page.items.iter().enumerate() {
        println!("{}", content_unit_line(index, unit));
    }
}

fn print_content_formats_human(result: &ContentFormatsResult) {
    println!("Formats: {}", result.formats.len());
    for format in &result.formats {
        println!(
            "  format_id={} display_name=\"{}\" class={} subtype={} supported_versions=[{}] extensions=[{}] mime_types=[{}]",
            format.format_id,
            content_single_line(&format.display_name),
            asset_class_name(format.asset_class),
            format.subtype.as_deref().unwrap_or("-"),
            format.supported_versions.join(","),
            format.extensions.join(","),
            format.mime_types.join(",")
        );
        println!(
            "    parser={}@{} capabilities=parse:{},preview:{},frames:{},locations:{},export_source:{} tools=[{}] renderers=[{}] limitations=[{}]",
            format.parser.id,
            format.parser.version,
            format.capabilities.parse,
            format.capabilities.preview,
            format.capabilities.frames,
            format.capabilities.locations,
            format.capabilities.export_source,
            content_tools_text(&format.tools),
            content_renderers_text(&format.renderers),
            format.limitations.join("; ")
        );
    }
    println!("Asset classes: {}", result.asset_classes.len());
    for class in &result.asset_classes {
        println!(
            "  class_id={} label=\"{}\" supported={} frame_based={} formats=[{}] description=\"{}\"",
            class.class_id,
            content_single_line(&class.label),
            class.supported,
            class.frame_based,
            class.formats.join(","),
            content_single_line(&class.description)
        );
    }
}

pub(crate) fn print_content_inspect_human(result: &ContentInspectResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!(
        "Capability: {}",
        content_capability_text(&result.capability)
    );
    println!("Profile:");
    for line in content_profile_lines(&result.profile) {
        println!("{line}");
    }
    println!(
        "Units summary: total={} text_units={} kinds={}",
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
    );
    if !result.tracks.is_empty() {
        println!("Tracks: {}", result.tracks.len());
        for track in &result.tracks {
            println!("  {}", timed_track_text(track));
        }
    }
    if let Some(index) = &result.timed_index {
        print_timed_index_status("Timed index", index);
    }
    if let Some(model) = &result.model {
        println!("Model:");
        for line in model_summary_lines(model) {
            println!("{line}");
        }
    }
    if let Some(page) = &result.units {
        print_content_units_page(page);
    }
}

fn print_content_read_unit_human(result: &ContentReadUnitResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!("Unit: {} kind={}", result.unit_id, result.kind);
    println!("Locator: {}", content_compact_json(&result.locator));
    print!("File: role={}", content_file_role_name(result.file_role));
    if result.ordinal != 0 {
        print!(" ordinal={}", result.ordinal);
    }
    if let Some(relative_path) = &result.relative_path {
        print!(" relative_path={relative_path}");
    }
    println!();
    println!(
        "Range: offset={} chars_returned={} total_chars={} truncated={} sha256={}",
        result.offset,
        result.chars_returned,
        result.total_chars,
        result.truncated,
        result.text_sha256.as_deref().unwrap_or("-")
    );
    println!("Text:");
    println!("{}", result.text);
}

fn print_content_preview_human(result: &ContentPreviewResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!(
        "Format: {} subtype={} parse_state={} preview_state={} kind={} title={} truncated={}",
        result.format_id,
        result.subtype.as_deref().unwrap_or("-"),
        content_parse_state_name(result.parse_state),
        content_preview_state_name(result.preview_state),
        content_preview_kind_name(result.kind),
        result
            .title
            .as_deref()
            .map(content_single_line)
            .unwrap_or_else(|| "-".to_string()),
        result.truncated
    );
    println!(
        "Warnings: {}",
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
    );
    println!(
        "Capability: {}",
        content_capability_text(&result.capability)
    );
    if let Some(text) = &result.text {
        println!("Text: {}", content_single_line(text));
    }
    println!("Blocks: {}", result.blocks.len());
    for (index, block) in result.blocks.iter().enumerate() {
        let mut line = format!(
            "  [{index}] kind={} locator={} text={}",
            block.kind,
            content_compact_json(&block.locator),
            content_single_line(&block.text)
        );
        if let Some(unit_id) = &block.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        if let Some(page) = block.page {
            line.push_str(&format!(" page={page}"));
        }
        println!("{line}");
    }
    println!("Sheets: {}", result.sheets.len());
    for (index, sheet) in result.sheets.iter().enumerate() {
        println!(
            "  [{index}] name={} columns={} rows={} truncated={}",
            content_single_line(&sheet.name),
            sheet.columns,
            sheet.rows.len(),
            sheet.truncated
        );
        for (row_index, row) in sheet.rows.iter().enumerate() {
            println!(
                "    row[{row_index}]: {}",
                row.iter()
                    .map(|cell| content_single_line(cell))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
    }
    println!("Cues: {}", result.cues.len());
    for (index, cue) in result.cues.iter().enumerate() {
        let mut line = format!(
            "  [{index}] start_ms={} end_ms={} locator={} text={}",
            cue.start_ms,
            cue.end_ms,
            content_compact_json(&cue.locator),
            content_single_line(&cue.text)
        );
        if let Some(unit_id) = &cue.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        println!("{line}");
    }
    println!("Entries: {}", result.entries.len());
    for (index, entry) in result.entries.iter().enumerate() {
        let mut line = format!(
            "  [{index}] path={} directory={} size_bytes={}",
            content_single_line(&entry.path),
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
            line.push_str(&format!(" text={}", content_single_line(text)));
        }
        println!("{line}");
    }
    if let Some(timeline) = &result.timed {
        print_timed_timeline(timeline);
    }
    if let Some(model) = &result.model {
        println!("Model:");
        for line in model_summary_lines(&model.summary) {
            println!("{line}");
        }
        println!("  previews: {}", model.previews.len());
        for (index, preview) in model.previews.iter().enumerate() {
            let mut line = format!(
                "    [{index}] preview_id={} kind={} renderer={}@{}",
                preview.preview_id,
                preview_kind_name(preview.kind),
                preview.renderer.id,
                preview.renderer.version
            );
            if let Some(fallback) = &preview.fallback {
                line.push_str(&format!(" fallback={fallback}"));
            }
            line.push_str(&format!(
                " selector={}",
                content_compact_json(&preview.selector)
            ));
            println!("{line}");
        }
    }
}

fn print_content_audition_human(result: &ContentAuditionResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!("Track: {}", result.track_id);
    println!(
        "Format: {} mime={} sample_rate_hz={} channels={}",
        result.format, result.mime, result.sample_rate_hz, result.channels
    );
    println!(
        "Range: start_ms={} end_ms={} duration_ms={}",
        result.start_ms, result.end_ms, result.duration_ms
    );
    println!(
        "Clip: byte_length={} sha256={} cache_key={}",
        result.byte_length, result.sha256, result.cache_key
    );
    println!(
        "Processor: {}@{} tools=[{}]",
        result.processor.id,
        result.processor.version,
        timed_tools_text(&result.tools)
    );
    if result.data_base64.is_some() {
        println!("Audio bytes returned inline (base64); use --output <file> to save the WAV");
    } else {
        println!("Audio bytes omitted; pass --output <file> or --json to fetch the cached clip");
    }
}

pub(crate) fn cmd_content(
    runtime_dir: &Path,
    json_output: bool,
    command: ContentCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ContentCommands::Formats => {
            let result = client
                .content_formats()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_formats_human(&result);
            }
        }
        ContentCommands::Inspect {
            asset_id,
            version_id,
            include_units,
            units_limit,
            units_cursor,
        } => {
            let result = client
                .content_inspect(&ContentInspectParams {
                    asset_id,
                    version_id,
                    include_units: include_units.then_some(true),
                    units_limit,
                    units_cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_inspect_human(&result);
            }
        }
        ContentCommands::Units {
            asset_id,
            version_id,
            kind,
            limit,
            cursor,
        } => {
            let result = client
                .content_units(&ContentUnitsParams {
                    asset_id,
                    version_id,
                    kind,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_units_page(&result);
            }
        }
        ContentCommands::ReadUnit {
            asset_id,
            version_id,
            unit_id,
            offset,
            max_chars,
        } => {
            let result = client
                .content_read_unit(&ContentReadUnitParams {
                    asset_id,
                    version_id,
                    unit_id,
                    offset,
                    max_chars,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_read_unit_human(&result);
            }
        }
        ContentCommands::Preview {
            asset_id,
            version_id,
            unit_id,
            page,
            time_ms,
            max_chars,
            limit,
            kind,
            selector,
            skin,
            animation,
            expression,
            views,
            background,
            width,
            height,
            columns,
        } => {
            let preview_kind = match kind.as_deref() {
                Some(text) => Some(parse_content_preview_kind(text)?),
                None => None,
            };
            let has_flat_selector = skin.is_some()
                || animation.is_some()
                || expression.is_some()
                || !views.is_empty()
                || width.is_some()
                || height.is_some()
                || columns.is_some();
            let model_time = preview_kind == Some(ContentPreviewKind::Model) || has_flat_selector;
            let model_selector = if let Some(raw) = &selector {
                if has_flat_selector {
                    return Err(CliError::with_code(
                        "--selector cannot be combined with --skin/--animation/--expression/--view/--width/--height/--columns",
                        2,
                    ));
                }
                if model_time && time_ms.is_some() {
                    return Err(CliError::with_code(
                        "--selector cannot be combined with --time-ms (put sample_ms inside the selector)",
                        2,
                    ));
                }
                let value = load_json_or_file(raw, "selector")?;
                let selector: ModelPreviewSelector = serde_json::from_value(value)
                    .map_err(|error| CliError::new(format!("invalid model selector: {error}")))?;
                Some(selector)
            } else if has_flat_selector || model_time {
                let background = match background.as_deref() {
                    Some(text) => Some(parse_preview_background(text)?),
                    None => None,
                };
                Some(ModelPreviewSelector {
                    views: if views.is_empty() {
                        None
                    } else {
                        Some(views.clone())
                    },
                    skin: skin.clone(),
                    animation: animation.clone(),
                    expression: expression.clone(),
                    sample_ms: if model_time { time_ms } else { None },
                    background,
                    width,
                    height,
                    columns,
                })
            } else {
                None
            };
            let content_time_ms = if model_time {
                None
            } else {
                match time_ms {
                    Some(value) => Some(
                        u32::try_from(value)
                            .map_err(|_| CliError::with_code("--time-ms must fit in 32 bits", 2))?,
                    ),
                    None => None,
                }
            };
            let result = client
                .content_preview(&ContentPreviewParams {
                    asset_id,
                    version_id,
                    unit_id,
                    page,
                    time_ms: content_time_ms,
                    max_chars,
                    limit,
                    kind: preview_kind,
                    selector: model_selector,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_preview_human(&result);
            }
        }
        ContentCommands::Audition {
            asset_id,
            version_id,
            track_id,
            start_ms,
            end_ms,
            duration_ms,
            sample_rate_hz,
            channels,
            inline,
            output,
        } => {
            let want_data = inline || json_output || output.is_some();
            let result = client
                .content_audition(&ContentAuditionParams {
                    asset_id,
                    version_id,
                    track_id,
                    start_ms,
                    end_ms,
                    duration_ms,
                    sample_rate_hz,
                    channels,
                    inline: Some(want_data),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(output) = &output {
                let data = result
                    .data_base64
                    .as_deref()
                    .ok_or_else(|| CliError::new("Core returned no audition audio data"))?;
                let bytes = decode_base64_std(data)?;
                write_local_file(output, &bytes)?;
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_audition_human(&result);
                if let Some(output) = &output {
                    println!("Wrote WAV to {}", output.display());
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn cmd_media(
    runtime_dir: &Path,
    json_output: bool,
    command: MediaCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MediaCommands::Index { command } => match command {
            MediaIndexCommands::Submit {
                asset_id,
                version_id,
                force,
                wait,
                idempotency_key,
            } => {
                let result = client
                    .admin_media_index_submit(
                        &MediaIndexSubmitParams {
                            asset_id,
                            version_id,
                            force: force.then_some(true),
                        },
                        idempotency_key.as_deref(),
                    )
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if wait {
                    let job = wait_for_terminal_job(&mut client, &result.job_id)?;
                    if json_output {
                        let value = serde_json::to_value(&job).map_err(|error| {
                            CliError::new(format!("JSON encode failed: {error}"))
                        })?;
                        print_json(&value)?;
                    } else {
                        print_job_human(&job);
                    }
                } else if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("job_id={}", result.job_id);
                    println!("asset_id={}", result.asset_id);
                    println!("version_id={}", result.version_id);
                    println!("reused={}", result.reused);
                }
            }
        },
    }
    Ok(())
}
