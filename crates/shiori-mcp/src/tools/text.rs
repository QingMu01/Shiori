//! Formatting helpers shared by several tool families: enum-to-text
//! conversions, technical facts, timed-track and preview-kind text, and the
//! small JSON helpers used when reading arguments.

use serde_json::{Map, Value};
use shiori_api::{
    ApiError, ErrorCode, FileRole, HitReason, ProcessingState, Rational, Rect, TimedMatch,
    TimedPreviewMeta, TimedToolRef, TimedTrackKind,
};

use crate::core_client::CoreError;

pub(super) fn file_role_str(role: FileRole) -> &'static str {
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

pub(super) fn processing_state_str(state: ProcessingState) -> &'static str {
    match state {
        ProcessingState::Ready => "ready",
        ProcessingState::Pending => "pending",
        ProcessingState::Missing => "missing",
    }
}

pub(super) fn rect_str(rect: &Rect) -> String {
    format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height)
}

pub(super) fn format_facts(facts: &shiori_api::SearchFacts) -> String {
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

pub(super) fn format_reason(reason: &HitReason) -> String {
    format!(
        "{}:{} - {}",
        reason.kind.as_str(),
        reason.field,
        reason.detail
    )
}

pub(super) fn rational_text(value: &Rational) -> String {
    format!("{}/{}", value.num, value.den)
}

pub(super) fn timed_track_kind_str(kind: TimedTrackKind) -> &'static str {
    kind.as_str()
}

pub(super) fn timed_tools_text(tools: &[TimedToolRef]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(|tool| format!("{}@{}", tool.id, tool.version))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn format_timed_match(label: &str, timed: &TimedMatch) -> String {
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

pub(super) fn format_timed_preview_meta(meta: &TimedPreviewMeta) -> Vec<String> {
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

pub(super) fn class_str(class: shiori_api::AssetClass) -> &'static str {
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

pub(super) fn preview_kind_str(kind: shiori_api::PreviewKind) -> &'static str {
    match kind {
        shiori_api::PreviewKind::Frame => "frame",
        shiori_api::PreviewKind::ContactSheet => "contact_sheet",
        shiori_api::PreviewKind::Filmstrip => "filmstrip",
        shiori_api::PreviewKind::SlotOverlay => "slot_overlay",
    }
}

pub(super) fn preview_background_str(background: shiori_api::PreviewBackground) -> &'static str {
    match background {
        shiori_api::PreviewBackground::Checkerboard => "checkerboard",
        shiori_api::PreviewBackground::Light => "light",
        shiori_api::PreviewBackground::Dark => "dark",
    }
}

pub(super) fn error_reason_or_message(error: &ApiError) -> String {
    error
        .details
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| error.message.clone())
}

pub(super) fn arguments_object(arguments: &Value) -> Result<&Map<String, Value>, CoreError> {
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

pub(super) fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

pub(super) fn single_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}
