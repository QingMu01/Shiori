//! `shiori preview get|read|timed|model` and preview/timed-media text rendering.

use std::path::{Path, PathBuf};

use shiori_api::{
    ContentTimedTimeline, MediaIndexCheckpointView, MediaIndexStatusView, ModelPreviewSelector,
    PreviewKind, PreviewManifest, PreviewReadParams, PreviewReadResult, PreviewsGetParams,
    PreviewsModelParams, PreviewsModelResult, PreviewsTimedParams, PreviewsTimedResult, Rational,
    TimedMatch, TimedPreviewMeta, TimedToolRef, TimedTrackView,
};

use super::content::{content_compact_json, model_preview_meta_lines};
use super::import::{
    decode_base64_std, parse_frame_selector, parse_preview_background, parse_preview_kind,
    write_local_file,
};
use super::session::{preview_background_name, preview_kind_name};
use super::{CliError, admin_client, client_error_message, print_json};

pub(crate) struct PreviewGetArgs {
    pub(crate) asset_id: String,
    pub(crate) version_id: Option<String>,
    pub(crate) kind: String,
    pub(crate) sequence: Option<String>,
    pub(crate) frame_key: Option<String>,
    pub(crate) frame_selector: Option<String>,
    pub(crate) background: Option<String>,
    pub(crate) columns: Option<u32>,
    pub(crate) output: Option<PathBuf>,
}

fn rational_text(value: &Rational) -> String {
    format!("{}/{}", value.num, value.den)
}

pub(crate) fn timed_track_text(track: &TimedTrackView) -> String {
    let mut text = format!(
        "track_id={} kind={} codec={} stream_index={} time_base={} start_pts={}",
        track.track_id,
        track.kind.as_str(),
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

pub(crate) fn timed_tools_text(tools: &[TimedToolRef]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(|tool| format!("{}@{}", tool.id, tool.version))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn print_timed_index_status(label: &str, index: &MediaIndexStatusView) {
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
    println!(
        "{label}: version_id={} status={} source_digest={} job_id={} tools=[{}] warnings=[{warnings}] checkpoints={} statistics={} updated_at={}",
        index.version_id,
        index.status,
        index.source_digest,
        index.job_id.as_deref().unwrap_or("-"),
        timed_tools_text(&index.tools),
        index.checkpoints.len(),
        content_compact_json(&index.statistics),
        index.updated_at
    );
}

pub(crate) fn print_media_index_checkpoints(checkpoints: &[MediaIndexCheckpointView]) {
    for (index, checkpoint) in checkpoints.iter().enumerate() {
        let range = match (checkpoint.range_start_ms, checkpoint.range_end_ms) {
            (Some(start), Some(end)) => format!("{start}-{end}"),
            (Some(start), None) => format!("{start}-"),
            _ => "-".to_string(),
        };
        println!(
            "  checkpoint[{index}]: key={} track_id={} stage={} range_ms={range} status={} digest={} updated_at={}",
            checkpoint.checkpoint_key,
            checkpoint.track_id.as_deref().unwrap_or("-"),
            checkpoint.stage,
            checkpoint.status,
            checkpoint.output_digest.as_deref().unwrap_or("-"),
            checkpoint.updated_at
        );
    }
}

fn print_timed_preview_meta(meta: &TimedPreviewMeta) {
    let spec = &meta.spec;
    println!(
        "Timed: track_id={} time_base={} mapping_policy={} columns={} target_count={} extractor={}@{} tools=[{}]",
        meta.track_id,
        rational_text(&meta.time_base),
        meta.mapping_policy,
        meta.columns,
        meta.plan.target_count,
        meta.extractor.id,
        meta.extractor.version,
        timed_tools_text(&meta.tools)
    );
    let mut spec_text = format!(
        "Timed spec: start_ms={} end_ms={} sample_rate_hz={}",
        spec.start_ms,
        spec.end_ms,
        rational_text(&spec.sample_rate_hz)
    );
    if let Some(track_id) = &spec.track_id {
        spec_text.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(playback_fps) = &spec.playback_fps {
        spec_text.push_str(&format!(" playback_fps={}", rational_text(playback_fps)));
    }
    println!("{spec_text}");
}

pub(crate) fn timed_match_text(label: &str, timed: &TimedMatch) -> String {
    let mut line = format!(
        "{label}: track_id={} track_kind={} start_ms={} end_ms={} hit_basis={}",
        timed.track_id,
        timed.track_kind.as_str(),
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

pub(crate) fn print_timed_timeline(timeline: &ContentTimedTimeline) {
    println!(
        "Timed: duration_ms={} preview_via={} audition_via={} tracks={} timed_index={}",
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
    );
    for track in &timeline.tracks {
        println!("  {}", timed_track_text(track));
    }
    if let Some(index) = &timeline.timed_index {
        print_timed_index_status("  timed_index", index);
    }
    for count in &timeline.unit_counts {
        println!(
            "  timed_unit_count: track_id={} kind={} count={}",
            count.track_id.as_deref().unwrap_or("-"),
            count.kind,
            count.count
        );
    }
}

pub(crate) fn preview_manifest_human(manifest: &PreviewManifest) {
    println!("Preview: {}", manifest.preview_id);
    println!("Kind: {}", preview_kind_name(manifest.kind));
    println!("Asset: {}", manifest.asset_id);
    println!("Version: {}", manifest.version_id);
    if let Some(sequence) = &manifest.sequence {
        println!("Sequence: {sequence}");
    }
    println!(
        "Background: {}  Size: {}x{}  Frames: {}",
        preview_background_name(manifest.background),
        manifest.width,
        manifest.height,
        manifest.frames.len()
    );
    println!(
        "Processor: {}@{}",
        manifest.processor.id, manifest.processor.version
    );
    if let Some(meta) = &manifest.timed {
        print_timed_preview_meta(meta);
    }
    if let Some(meta) = &manifest.model {
        for line in model_preview_meta_lines(meta) {
            println!("{line}");
        }
    }
    for frame in &manifest.frames {
        let mut line = format!(
            "  #{} {} empty={} source=({},{},{},{}) preview=({},{},{},{})",
            frame.label,
            frame.frame_key,
            frame.empty,
            frame.source_rect.x,
            frame.source_rect.y,
            frame.source_rect.width,
            frame.source_rect.height,
            frame.preview_rect.x,
            frame.preview_rect.y,
            frame.preview_rect.width,
            frame.preview_rect.height
        );
        if let Some(target_time) = &frame.target_time {
            line.push_str(&format!(" target_time={}", rational_text(target_time)));
        }
        if let Some(target_time_ms) = frame.target_time_ms {
            line.push_str(&format!(" target_time_ms={target_time_ms}"));
        }
        if let Some(source_pts_ticks) = frame.source_pts_ticks {
            line.push_str(&format!(" source_pts_ticks={source_pts_ticks}"));
        }
        if let Some(source_pts_time_base) = &frame.source_pts_time_base {
            line.push_str(&format!(
                " source_pts_time_base={}",
                rational_text(source_pts_time_base)
            ));
        }
        if let Some(source_frame_key) = &frame.source_frame_key {
            line.push_str(&format!(" source_frame_key={source_frame_key}"));
        }
        if let Some(decode_index) = frame.decode_index {
            line.push_str(&format!(" decode_index={decode_index}"));
        }
        println!("{line}");
    }
}

pub(crate) fn cmd_preview_get(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewGetArgs,
) -> Result<(), CliError> {
    let kind = parse_preview_kind(&args.kind)?;
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    let frame_selector = match args.frame_selector.as_deref() {
        Some(text) => Some(parse_frame_selector(text)?),
        None => None,
    };
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsGetParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        kind,
        sequence: args.sequence,
        frame_key: args.frame_key,
        frame_selector,
        background,
        columns: args.columns,
    };
    let manifest = client
        .previews_get(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: manifest.preview_id.clone(),
                max_size: None,
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
    }
    if json_output {
        let value = serde_json::to_value(&manifest)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&manifest);
        if let Some(output) = &args.output {
            println!("Wrote PNG to {}", output.display());
        }
    }
    Ok(())
}

pub(crate) fn cmd_preview_read(
    runtime_dir: &Path,
    json_output: bool,
    preview_id: String,
    output: Option<PathBuf>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result: PreviewReadResult = client
        .previews_read(&PreviewReadParams {
            preview_id,
            max_size: None,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if let Some(output) = &output {
        let bytes = decode_base64_std(&result.data_base64)?;
        write_local_file(output, &bytes)?;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        println!(
            "PNG: {} bytes, sha256 {}",
            result.byte_length, result.image_sha256
        );
        if let Some(output) = &output {
            println!("Wrote PNG to {}", output.display());
        } else {
            println!("Use --output <path> to save the PNG, or --json for base64 data");
        }
    }
    Ok(())
}

pub(crate) struct PreviewTimedArgs {
    pub(crate) asset_id: String,
    pub(crate) version_id: Option<String>,
    pub(crate) track_id: Option<String>,
    pub(crate) start_ms: u64,
    pub(crate) end_ms: u64,
    pub(crate) sample_rate_num: u64,
    pub(crate) sample_rate_den: u64,
    pub(crate) playback_fps_num: Option<u64>,
    pub(crate) playback_fps_den: Option<u64>,
    pub(crate) kind: String,
    pub(crate) columns: Option<u32>,
    pub(crate) background: Option<String>,
    pub(crate) inline: bool,
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn cmd_preview_timed(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewTimedArgs,
) -> Result<(), CliError> {
    let kind = match args.kind.as_str() {
        "filmstrip" => PreviewKind::Filmstrip,
        "contact_sheet" => PreviewKind::ContactSheet,
        other => {
            return Err(CliError::with_code(
                format!(
                    "invalid timed preview kind `{other}` (expected filmstrip or contact_sheet)"
                ),
                2,
            ));
        }
    };
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    if args.sample_rate_num == 0 || args.sample_rate_den == 0 {
        return Err(CliError::with_code(
            "sample rate numerator and denominator must be positive",
            2,
        ));
    }
    match (args.playback_fps_num, args.playback_fps_den) {
        (Some(num), Some(den)) => {
            if num == 0 || den == 0 {
                return Err(CliError::with_code(
                    "playback fps numerator and denominator must be positive",
                    2,
                ));
            }
        }
        (None, None) => {}
        _ => {
            return Err(CliError::with_code(
                "--playback-fps-num and --playback-fps-den must be provided together",
                2,
            ));
        }
    }
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsTimedParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        track_id: args.track_id,
        kind: Some(kind),
        start_ms: args.start_ms,
        end_ms: args.end_ms,
        sample_rate_hz: Rational::new(args.sample_rate_num, args.sample_rate_den),
        columns: args.columns,
        background,
        inline: args.inline.then_some(true),
    };
    let result: PreviewsTimedResult = client
        .previews_timed(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let mut wrote = false;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: result.preview.preview_id.clone(),
                max_size: None,
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
        wrote = true;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        if wrote {
            if let Some(output) = &args.output {
                println!("Wrote PNG to {}", output.display());
            }
        } else {
            println!("Use --output <path> to save the PNG, or --json for the manifest");
        }
    }
    Ok(())
}

pub(crate) struct PreviewModelArgs {
    pub(crate) asset_id: String,
    pub(crate) version_id: Option<String>,
    pub(crate) views: Vec<String>,
    pub(crate) skin: Option<String>,
    pub(crate) animation: Option<String>,
    pub(crate) expression: Option<String>,
    pub(crate) sample_ms: Option<u64>,
    pub(crate) background: Option<String>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) columns: Option<u32>,
    pub(crate) inline: bool,
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn cmd_preview_model(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewModelArgs,
) -> Result<(), CliError> {
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    let has_selector = !args.views.is_empty()
        || args.skin.is_some()
        || args.animation.is_some()
        || args.expression.is_some()
        || args.sample_ms.is_some()
        || background.is_some()
        || args.width.is_some()
        || args.height.is_some()
        || args.columns.is_some();
    let selector = if has_selector {
        Some(ModelPreviewSelector {
            views: if args.views.is_empty() {
                None
            } else {
                Some(args.views.clone())
            },
            skin: args.skin.clone(),
            animation: args.animation.clone(),
            expression: args.expression.clone(),
            sample_ms: args.sample_ms,
            background,
            width: args.width,
            height: args.height,
            columns: args.columns,
        })
    } else {
        None
    };
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsModelParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        selector,
        inline: args.inline.then_some(true),
    };
    let result: PreviewsModelResult = client
        .previews_model(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let mut wrote = false;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: result.preview.preview_id.clone(),
                max_size: None,
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
        wrote = true;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        if wrote {
            if let Some(output) = &args.output {
                println!("Wrote PNG to {}", output.display());
            }
        } else {
            println!("Use --output <path> to save the PNG, or --json for the manifest");
        }
    }
    Ok(())
}
