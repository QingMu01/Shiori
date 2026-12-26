//! `get_previews`: frame, sequence, contact-sheet, filmstrip, timed and
//! model previews as numbered MCP content blocks.

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, CandidatesPreviewResult, ErrorCode, ModelPreviewMeta, ModelPreviewSelector,
    PreviewFrame, PreviewManifest, PreviewReadResult, PreviewsModelResult, PreviewsTimedResult,
    ProcessorRef,
};

use super::candidates::format_candidate_preview_text;
use super::text::{
    arguments_object, file_role_str, format_timed_preview_meta, preview_background_str,
    preview_kind_str, rational_text, rect_str,
};
use super::{ToolOutput, image_block, resource_link, text_block};
use crate::core_client::{CoreConfig, CoreError, parse_result};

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

pub(super) fn format_preview_manifest(manifest: &PreviewManifest) -> String {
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

pub(super) fn processor_ref_text(processor: Option<&ProcessorRef>) -> String {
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

pub(super) fn parse_model_selector(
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

fn candidate_preview_metadata(result: &CandidatesPreviewResult) -> Value {
    let mut metadata = serde_json::to_value(result).unwrap_or(Value::Null);
    if let Some(object) = metadata.as_object_mut() {
        object.remove("preview");
    }
    metadata
}

fn preview_read_params(preview_id: &str, object: &Map<String, Value>) -> Value {
    let mut params = Map::new();
    params.insert("preview_id".to_string(), json!(preview_id));
    if let Some(max_size) = object.get("max_size") {
        params.insert("max_size".to_string(), max_size.clone());
    }
    Value::Object(params)
}

pub(super) fn get_previews(
    config: &CoreConfig,
    arguments: &Value,
) -> Result<ToolOutput, CoreError> {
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
            preview_read_params(&result.preview.preview_id, object),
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
            preview_read_params(&result.preview.preview_id, object),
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
        for key in [
            "kind",
            "sequence",
            "frame_key",
            "frame_selector",
            "background",
            "columns",
        ] {
            if let Some(value) = object.get(key) {
                params.insert(key.to_string(), value.clone());
            }
        }
        let raw = config.call_value("candidates.preview", Value::Object(params))?;
        let result: CandidatesPreviewResult = parse_result(raw)?;
        let read_raw = config.call_value(
            "previews.read",
            preview_read_params(&result.preview.preview_id, object),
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
    let mut get_params = object.clone();
    get_params.remove("max_size");
    let manifest_raw = config.call_value("previews.get", Value::Object(get_params))?;
    let manifest: PreviewManifest = parse_result(manifest_raw)?;
    let read_raw = config.call_value(
        "previews.read",
        preview_read_params(&manifest.preview_id, object),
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
