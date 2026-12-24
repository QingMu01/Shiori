//! Phase 5.2A timed media engine: ffprobe/ffmpeg controlled probing and frame
//! extraction, shared rational sampling plans, timed previews and helpers used
//! by timed export and timed save-as.
//!
//! External tools are always invoked with argument arrays, sanitized
//! environment, isolated work directory, timeouts and bounded output; callers
//! must not hold database locks or transactions while calling these helpers.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentAuditionParams, ContentAuditionResult, ContentParseState,
    ContentPreviewState, ContentTimedTimeline, ContentWarning, ErrorCode, ExportToolRef, FileRole,
    InlinePreview, MAX_AUDITION_CLIP_MS, PreviewBackground, PreviewFrame, PreviewKind,
    PreviewManifest, PreviewsTimedParams, PreviewsTimedResult, ProcessorRef, Rational, Rect, Size,
    TimedPreviewMeta, TimedSamplingPlan, TimedSamplingSpec, TimedTargetTime, TimedTrackKind,
    TimedTrackView,
};

use crate::assets::{self, VersionRow};
use crate::auth::sha256_hex;
use crate::blob;
use crate::content::tools::{self, MediaTools};
use crate::content::{FormatDescriptor, PackageFile, ParsedContent, warning, warning_with};
use crate::db;
use crate::dispatch::AuthContext;
use crate::media::{DecodedPixels, MAX_SOURCE_BYTES, MAX_SOURCE_DIMENSION, MAX_SOURCE_PIXELS};
use crate::params;
use crate::processor::{
    self, FrameLayoutInput, LayoutRenderCanvas, LayoutRequest, RenderFrame, RenderSource,
};
use crate::state::CoreState;
use crate::store;
use crate::time::now_rfc3339;

pub const MAX_TIMED_TARGETS: u32 = 1024;
pub const MAX_MEDIA_FRAMES_PER_TRACK: usize = 200_000;
pub const MAX_TIMED_TASK_DECODED_BYTES: u64 = 512 * 1024 * 1024;
pub const EXTRACTOR_ID: &str = "shiori-ffmpeg-frame";
pub const EXTRACTOR_VERSION: &str = "1";
pub const TIMED_PREVIEW_PROCESSOR_ID: &str = "shiori-timed-preview";
pub const TIMED_PREVIEW_PROCESSOR_VERSION: &str = "1";
pub const TIMED_EXPORT_PROCESSOR_ID: &str = "shiori-export-timed";
pub const TIMED_EXPORT_PROCESSOR_VERSION: &str = "1";
pub const TIMED_SAVE_AS_PROCESSOR_ID: &str = "shiori-save-as-timed";
pub const TIMED_SAVE_AS_PROCESSOR_VERSION: &str = "1";
pub const MAPPING_POLICY: &str = "display_interval_clamp_edges";
pub const AUDITION_PROCESSOR_ID: &str = "shiori-ffmpeg-audition";
pub const AUDITION_PROCESSOR_VERSION: &str = "1";
pub const SUBTITLE_EXTRACTOR_ID: &str = "shiori-ffmpeg-subtitles";
pub const SUBTITLE_EXTRACTOR_VERSION: &str = "1";
const SUBTITLE_EXTRACT_TIMEOUT_MS: u64 = 30_000;
const MAX_SUBTITLE_BYTES: u64 = 8 * 1024 * 1024;
const AUDIO_EXTRACT_TIMEOUT_MS: u64 = 60_000;

const PROBE_TIMEOUT_MS: u64 = 20_000;
const FRAME_PROBE_TIMEOUT_MS: u64 = 60_000;
const FRAME_EXTRACT_TIMEOUT_MS: u64 = 30_000;
const MAX_STREAM_PROBE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_FRAME_PROBE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMediaFrame {
    pub track_id: String,
    pub frame_key: String,
    pub decode_index: u32,
    pub source_pts_ticks: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<i64>,
    #[serde(default)]
    pub keyframe: bool,
    #[serde(default)]
    pub sample_roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_cache_key: Option<String>,
}

impl StoredMediaFrame {
    pub fn sample_roles_json(&self) -> String {
        serde_json::to_string(&self.sample_roles).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn from_sample_roles_json(raw: &str) -> Vec<String> {
        serde_json::from_str(raw).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct TimedMappedTarget {
    pub index: u32,
    pub frame_key: String,
    pub target_time: Rational,
    pub target_time_ms: f64,
    pub source_frame_key: String,
    pub decode_index: u32,
    pub source_pts_ticks: i64,
    pub source_pts_time_base: Rational,
    pub output_width: u32,
    pub output_height: u32,
    pub logical_display_width: u32,
    pub logical_display_height: u32,
    pub rotation: i32,
    pub sar: Option<Rational>,
}

#[derive(Debug, Clone)]
pub struct ExtractedSourceFrame {
    pub frame: StoredMediaFrame,
    pub pixels: DecodedPixels,
    pub pixel_sha256: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedFrameMeta {
    pub pixel_sha256: String,
    pub width: u32,
    pub height: u32,
}

/// Enforces the per-task raw decoded byte budget for unique source frames.
pub fn ensure_timed_decode_budget(unique_frames: usize, frame_bytes: u64) -> Result<(), ApiError> {
    let required = frame_bytes.saturating_mul(unique_frames as u64);
    if required > MAX_TIMED_TASK_DECODED_BYTES {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed frame extraction exceeds the decode budget",
        )
        .with_detail("reason", "timed_decode_budget_exceeded")
        .with_detail("max_bytes", MAX_TIMED_TASK_DECODED_BYTES)
        .with_detail("required_bytes", required)
        .with_detail("unique_frames", unique_frames as u64));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Geometry and frame extraction
// ---------------------------------------------------------------------------

pub fn normalize_rotation(raw: i64) -> i32 {
    match raw.rem_euclid(360) {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

/// Output pixel canvas dimensions after baking container rotation into the
/// decoded frame. SAR is recorded but source pixels are never resampled.
pub fn output_canvas_size(width: u32, height: u32, rotation: i32) -> (u32, u32) {
    match normalize_rotation(i64::from(rotation)) {
        90 | 270 => (height, width),
        _ => (width, height),
    }
}

/// Logical display dimensions: sample aspect ratio applied horizontally to
/// coded pixels, then display-matrix rotation swaps width/height.
pub fn logical_display_dimensions(
    width: u32,
    height: u32,
    sar: Option<Rational>,
    rotation: i32,
) -> (u32, u32) {
    let sar_width = match sar {
        Some(sar) if sar.den > 0 && sar.num > 0 => {
            let scaled = (u128::from(width) * u128::from(sar.num) + u128::from(sar.den) / 2)
                / u128::from(sar.den);
            scaled.max(1).min(u128::from(u32::MAX)) as u32
        }
        _ => width,
    };
    match normalize_rotation(i64::from(rotation)) {
        90 | 270 => (height, sar_width),
        _ => (sar_width, height),
    }
}

/// Rotates straight-alpha RGBA8 pixels to match the container display matrix.
/// The mapping matches FFmpeg autorotate for the normalized rotation metadata:
/// 90 rotates counter-clockwise, 270 clockwise and 180 flips both axes.
pub fn rotate_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    rotation: i32,
) -> Result<(Vec<u8>, u32, u32), ApiError> {
    let needed = (width as usize) * (height as usize) * 4;
    if rgba.len() < needed {
        return Err(invalid_media_error("decoded frame buffer is truncated"));
    }
    let rotation = normalize_rotation(i64::from(rotation));
    if rotation == 0 {
        return Ok((rgba[..needed].to_vec(), width, height));
    }
    if !matches!(rotation, 90 | 180 | 270) {
        return Ok((rgba[..needed].to_vec(), width, height));
    }
    let (dst_w, dst_h) = output_canvas_size(width, height, rotation);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let src = ((y as usize) * (width as usize) + x as usize) * 4;
            let (dx, dy) = match rotation {
                90 => (y, width - 1 - x),
                180 => (width - 1 - x, height - 1 - y),
                _ => (height - 1 - y, x),
            };
            let dst = ((dy as usize) * (dst_w as usize) + dx as usize) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    Ok((out, dst_w, dst_h))
}

fn tool_missing_error(tool: &str) -> ApiError {
    ApiError::new(
        ErrorCode::UnsupportedType,
        "required external media tool is unavailable",
    )
    .with_detail("reason", "tool_missing")
    .with_detail("tool", tool.to_string())
}

pub fn invalid_media_error(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message).with_detail("reason", "invalid_timed_media")
}

pub fn no_video_track_error() -> ApiError {
    ApiError::new(
        ErrorCode::UnsupportedType,
        "no video track is available for frame sampling",
    )
    .with_detail("reason", "no_video_track")
}

pub fn no_video_frames_error() -> ApiError {
    ApiError::new(
        ErrorCode::UnsupportedType,
        "video track has no decodable frames",
    )
    .with_detail("reason", "no_video_frames")
}

fn extraction_failed(message: impl Into<String>, detail: Option<String>) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", "frame_extraction_failed");
    if let Some(detail) = detail {
        error = error.with_detail("detail", detail);
    }
    error
}

fn video_frame_geometry(track: &TimedTrackView) -> Result<(u32, u32, u64, u64), ApiError> {
    let width = track
        .width
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid_media_error("video track is missing frame dimensions"))?;
    let height = track
        .height
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid_media_error("video track is missing frame dimensions"))?;
    if width > MAX_SOURCE_DIMENSION || height > MAX_SOURCE_DIMENSION {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "video frame exceeds dimension limit",
        )
        .with_detail("reason", "dimension_limit_exceeded")
        .with_detail("max_dimension", MAX_SOURCE_DIMENSION));
    }
    let total_pixels = u64::from(width) * u64::from(height);
    if total_pixels > MAX_SOURCE_PIXELS {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "video frame exceeds pixel limit")
                .with_detail("reason", "pixel_limit_exceeded")
                .with_detail("max_pixels", MAX_SOURCE_PIXELS),
        );
    }
    let expected_bytes = total_pixels * 4;
    if expected_bytes > MAX_SOURCE_BYTES {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "video frame exceeds raw byte limit",
        )
        .with_detail("reason", "file_too_large")
        .with_detail("max_bytes", MAX_SOURCE_BYTES));
    }
    Ok((width, height, total_pixels, expected_bytes))
}

fn finish_extracted_pixels(
    raw: Vec<u8>,
    width: u32,
    height: u32,
    rotation: i32,
) -> Result<DecodedPixels, ApiError> {
    let rotation = normalize_rotation(i64::from(rotation));
    let (rgba, out_w, out_h) = if rotation == 0 {
        (raw, width, height)
    } else {
        rotate_rgba(&raw, width, height, rotation)?
    };
    let transparent = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] < 255)
        .count() as u64;
    Ok(DecodedPixels {
        width: out_w,
        height: out_h,
        has_alpha_channel: true,
        total_pixel_count: u64::from(out_w) * u64::from(out_h),
        transparent_pixel_count: transparent,
        rgba,
    })
}

/// Extracts one source frame as rotated straight-alpha RGBA8 pixels. The
/// selected frame is indexed by its presentation/decode output order.
pub fn extract_source_frame(
    blob_path: &Path,
    track: &TimedTrackView,
    frame: &StoredMediaFrame,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<DecodedPixels, ApiError> {
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let (width, height, _total_pixels, expected_bytes) = video_frame_geometry(track)?;
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let filter = format!("select=eq(n\\,{})", frame.decode_index);
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-noautorotate".into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-vf".into(),
        filter.into(),
        "-fps_mode".into(),
        "passthrough".into(),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgba".into(),
        "pipe:1".into(),
    ];
    let output = tools::run_tool_streaming(
        &binary,
        &args,
        temp_dir,
        FRAME_EXTRACT_TIMEOUT_MS,
        expected_bytes,
    )
    .map_err(|failure| {
        extraction_failed(
            "failed to extract source frame",
            Some(format!("{}: {}", failure.message, failure.stderr)),
        )
    })?;
    if output.status != 0 {
        return Err(extraction_failed(
            "failed to extract source frame",
            Some(output.stderr),
        ));
    }
    if output.stdout.len() as u64 != expected_bytes {
        return Err(extraction_failed(
            "extracted frame dimensions do not match track geometry",
            None,
        ));
    }
    finish_extracted_pixels(output.stdout, width, height, track.rotation.unwrap_or(0))
}

/// Extracts the requested unique source frames as one controlled FFmpeg
/// decode stream. Each frame is rotated, hashed and handed to `consume`
/// immediately so only one source frame's RGBA buffer is alive at a time.
#[allow(clippy::too_many_arguments)]
pub fn stream_frames_for_indices<C, F>(
    blob_path: &Path,
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
    decode_indices: &[u32],
    tools: &MediaTools,
    temp_dir: &Path,
    mut checkpoint: C,
    mut consume: F,
) -> Result<BTreeMap<u32, ExtractedFrameMeta>, ApiError>
where
    C: FnMut() -> Result<(), ApiError>,
    F: FnMut(ExtractedSourceFrame) -> Result<(), ApiError>,
{
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let (width, height, _total_pixels, expected_bytes) = video_frame_geometry(track)?;
    let frame_lookup: HashMap<u32, &StoredMediaFrame> = frames
        .iter()
        .map(|frame| (frame.decode_index, frame))
        .collect();
    let mut unique = BTreeSet::new();
    for decode_index in decode_indices {
        if !frame_lookup.contains_key(decode_index) {
            return Err(invalid_media_error("mapped source frame disappeared"));
        }
        unique.insert(*decode_index);
    }
    if unique.is_empty() {
        return Ok(BTreeMap::new());
    }
    ensure_timed_decode_budget(unique.len(), expected_bytes)?;
    let sorted: Vec<u32> = unique.into_iter().collect();
    let expected_frames = sorted.len();
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let filter = format!(
        "select={}",
        sorted
            .iter()
            .map(|index| format!("eq(n\\,{index})"))
            .collect::<Vec<_>>()
            .join("+")
    );
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-noautorotate".into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-vf".into(),
        filter.into(),
        "-fps_mode".into(),
        "passthrough".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "rgba".into(),
        "pipe:1".into(),
    ];
    let frame_bytes = usize::try_from(expected_bytes)
        .map_err(|_| invalid_media_error("video frame size exceeds addressable memory"))?;
    let rotation = track.rotation.unwrap_or(0);
    let mut next_index = 0usize;
    let mut extracted = BTreeMap::new();
    let result = tools::run_tool_raw_frames(
        &binary,
        &args,
        temp_dir,
        FRAME_EXTRACT_TIMEOUT_MS,
        frame_bytes,
        expected_frames,
        &mut checkpoint,
        |raw| {
            if next_index >= sorted.len() {
                return Err(extraction_failed(
                    "frame extractor produced extra frames",
                    None,
                ));
            }
            let decode_index = sorted[next_index];
            next_index += 1;
            let pixels = finish_extracted_pixels(raw, width, height, rotation)?;
            let pixel_sha256 = sha256_hex(&pixels.rgba);
            let meta = ExtractedFrameMeta {
                pixel_sha256: pixel_sha256.clone(),
                width: pixels.width,
                height: pixels.height,
            };
            let frame = (*frame_lookup
                .get(&decode_index)
                .ok_or_else(|| invalid_media_error("mapped source frame disappeared"))?)
            .clone();
            consume(ExtractedSourceFrame {
                frame,
                pixels,
                pixel_sha256,
            })?;
            extracted.insert(decode_index, meta);
            Ok(())
        },
    );
    match result {
        Ok(count) => {
            if count != expected_frames || next_index != expected_frames {
                return Err(extraction_failed(
                    "frame extractor produced fewer frames than expected",
                    None,
                ));
            }
            Ok(extracted)
        }
        Err(tools::RawFrameStreamError::Tool(failure)) => {
            if failure.timed_out {
                Err(extraction_failed(
                    "frame extraction timed out",
                    Some(format!("{} {}", failure.message, failure.stderr)),
                ))
            } else if failure.output_too_large {
                Err(extraction_failed(
                    "frame extraction output exceeds the configured limit",
                    None,
                ))
            } else {
                Err(extraction_failed(
                    "failed to extract source frames",
                    Some(format!("{}: {}", failure.message, failure.stderr)),
                ))
            }
        }
        Err(tools::RawFrameStreamError::Checkpoint(error))
        | Err(tools::RawFrameStreamError::Callback(error)) => Err(error),
        Err(tools::RawFrameStreamError::InvalidStream(message)) => Err(extraction_failed(
            "failed to extract source frames",
            Some(message),
        )),
    }
}

/// Extracts the unique source frames required by `mapped`, invoking
/// `checkpoint` while decoding so callers can enforce cancellation and time
/// budgets.
#[allow(clippy::too_many_arguments)]
pub fn stream_frames_for_mapping<C, F>(
    blob_path: &Path,
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
    mapped: &[TimedMappedTarget],
    tools: &MediaTools,
    temp_dir: &Path,
    checkpoint: C,
    consume: F,
) -> Result<BTreeMap<u32, ExtractedFrameMeta>, ApiError>
where
    C: FnMut() -> Result<(), ApiError>,
    F: FnMut(ExtractedSourceFrame) -> Result<(), ApiError>,
{
    let decode_indices: Vec<u32> = mapped.iter().map(|target| target.decode_index).collect();
    stream_frames_for_indices(
        blob_path,
        track,
        frames,
        &decode_indices,
        tools,
        temp_dir,
        checkpoint,
        consume,
    )
}

/// Persists extracted frame pixel digests into the derived `media_frames`
/// table so later storyboard/search work can reuse them without re-decoding.
pub fn update_media_frame_digests(
    state: &CoreState,
    version_id: &str,
    track_id: &str,
    extracted: &BTreeMap<u32, ExtractedFrameMeta>,
) -> Result<(), ApiError> {
    if extracted.is_empty() {
        return Ok(());
    }
    let conn = state.db.lock();
    for (decode_index, source) in extracted {
        db::map_db(
            "media frame digest update",
            conn.execute(
                "UPDATE media_frames SET pixel_sha256 = ?1
                 WHERE version_id = ?2 AND track_id = ?3 AND decode_index = ?4",
                params![
                    source.pixel_sha256,
                    version_id,
                    track_id,
                    i64::from(*decode_index)
                ],
            ),
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Sampling plan and target mapping (pure)
// ---------------------------------------------------------------------------

fn invalid_spec(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    if a == 0 { 1 } else { a }
}

pub fn reduce_rational(num: u64, den: u64) -> Option<Rational> {
    if den == 0 {
        return None;
    }
    let divisor = gcd_u64(num, den);
    Some(Rational {
        num: num / divisor,
        den: den / divisor,
    })
}

fn validate_positive_rational(value: &Rational, field: &str) -> Result<Rational, ApiError> {
    if value.num == 0 || value.den == 0 {
        return Err(invalid_spec(
            field,
            "invalid_rational",
            "rational numerator and denominator must be positive",
        ));
    }
    reduce_rational(value.num, value.den).ok_or_else(|| {
        invalid_spec(
            field,
            "invalid_rational",
            "rational denominator must be positive",
        )
    })
}

/// Validates a sampling spec and generates exact target times over the
/// left-closed right-open interval `[start_ms, end_ms)`.
pub fn compute_timed_targets(
    spec: &TimedSamplingSpec,
) -> Result<(TimedSamplingSpec, Vec<TimedTargetTime>), ApiError> {
    if spec.start_ms >= spec.end_ms {
        return Err(invalid_spec(
            "timed.end_ms",
            "out_of_range",
            "end_ms must be greater than start_ms",
        ));
    }
    let rate = validate_positive_rational(&spec.sample_rate_hz, "timed.sample_rate_hz")?;
    let playback_fps = match &spec.playback_fps {
        Some(value) => {
            let fps = validate_positive_rational(value, "timed.playback_fps")?;
            if fps.as_f64() > 1000.0 {
                return Err(invalid_spec(
                    "timed.playback_fps",
                    "invalid_value",
                    "playback_fps must be at most 1000",
                ));
            }
            Some(fps)
        }
        None => None,
    };
    let duration = u128::from(spec.end_ms) - u128::from(spec.start_ms);
    let numerator = duration
        .checked_mul(u128::from(rate.num))
        .ok_or_else(|| invalid_spec("timed.end_ms", "out_of_range", "range is too large"))?;
    let denominator = 1000u128 * u128::from(rate.den);
    let target_count = numerator.div_ceil(denominator);
    if target_count > u128::from(MAX_TIMED_TARGETS) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed sampling target count exceeds the limit",
        )
        .with_detail("field", "timed.sample_rate_hz")
        .with_detail("reason", "timed_target_limit_exceeded")
        .with_detail("max_targets", MAX_TIMED_TARGETS)
        .with_detail(
            "target_count",
            target_count.min(u128::from(u64::MAX)) as u64,
        ));
    }
    let target_count = target_count as u32;
    let mut targets = Vec::with_capacity(target_count as usize);
    for index in 0..target_count {
        let step_num = u128::from(index) * 1000u128 * u128::from(rate.den);
        let raw_num = u128::from(spec.start_ms)
            .checked_mul(u128::from(rate.num))
            .and_then(|value| value.checked_add(step_num))
            .ok_or_else(|| invalid_spec("timed.end_ms", "out_of_range", "target time overflow"))?;
        let raw_den = u128::from(rate.num);
        let divisor = gcd_u128(raw_num, raw_den);
        let target_num = raw_num / divisor;
        let target_den = raw_den / divisor;
        if target_num > u128::from(u64::MAX) || target_den > u128::from(u64::MAX) {
            return Err(invalid_spec(
                "timed.end_ms",
                "out_of_range",
                "target time is out of range",
            ));
        }
        let target_time = Rational {
            num: target_num as u64,
            den: target_den.max(1) as u64,
        };
        let target_time_ms = target_time.as_f64();
        targets.push(TimedTargetTime {
            index,
            frame_key: format!("s{index:02}"),
            target_time,
            target_time_ms,
        });
    }
    let normalized = TimedSamplingSpec {
        track_id: spec.track_id.clone(),
        start_ms: spec.start_ms,
        end_ms: spec.end_ms,
        sample_rate_hz: rate,
        playback_fps,
    };
    Ok((normalized, targets))
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    if a == 0 { 1 } else { a }
}

fn parse_rational_value(
    value: &Value,
    field: &str,
    allow_missing: bool,
) -> Result<Option<Rational>, ApiError> {
    if value.is_null() && allow_missing {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(invalid_spec(
            field,
            "invalid_type",
            "rational must be an object",
        ));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "num" | "den") {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown field `{field}.{key}`"),
            )
            .with_detail("field", format!("{field}.{key}"))
            .with_detail("reason", "unknown_field"));
        }
    }
    let num = object.get("num").and_then(Value::as_u64).ok_or_else(|| {
        invalid_spec(
            &format!("{field}.num"),
            "invalid_type",
            "rational num must be a non-negative integer",
        )
    })?;
    let den = object.get("den").and_then(Value::as_u64).ok_or_else(|| {
        invalid_spec(
            &format!("{field}.den"),
            "invalid_type",
            "rational den must be a non-negative integer",
        )
    })?;
    if num == 0 || den == 0 {
        return Err(invalid_spec(
            field,
            "invalid_rational",
            "rational numerator and denominator must be positive",
        ));
    }
    reduce_rational(num, den)
        .map(Some)
        .ok_or_else(|| invalid_spec(field, "invalid_rational", "invalid rational"))
}

/// Parses and validates a `TimedSamplingSpec` JSON object with strict field
/// checking. Error `field` values are prefixed with `field_prefix`.
pub fn parse_timed_sampling_spec(
    raw: &Value,
    field_prefix: &str,
) -> Result<(TimedSamplingSpec, Vec<TimedTargetTime>), ApiError> {
    let prefix_field = |suffix: &str| format!("{field_prefix}.{suffix}");
    let Some(object) = raw.as_object() else {
        return Err(invalid_spec(
            field_prefix,
            "invalid_type",
            "timed sampling spec must be an object",
        ));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "track_id" | "start_ms" | "end_ms" | "sample_rate_hz" | "playback_fps"
        ) {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("unknown field `{field_prefix}.{key}`"),
            )
            .with_detail("field", prefix_field(key))
            .with_detail("reason", "unknown_field"));
        }
    }
    let track_id = match object.get("track_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if text.is_empty() {
                return Err(invalid_spec(
                    &prefix_field("track_id"),
                    "invalid_value",
                    "track_id must not be empty",
                ));
            }
            Some(text.clone())
        }
        Some(_) => {
            return Err(invalid_spec(
                &prefix_field("track_id"),
                "invalid_type",
                "track_id must be a string",
            ));
        }
    };
    let start_ms = object
        .get("start_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            invalid_spec(
                &prefix_field("start_ms"),
                "invalid_type",
                "start_ms is required and must be a non-negative integer",
            )
        })?;
    let end_ms = object
        .get("end_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            invalid_spec(
                &prefix_field("end_ms"),
                "invalid_type",
                "end_ms is required and must be a non-negative integer",
            )
        })?;
    let rate_value = object.get("sample_rate_hz").ok_or_else(|| {
        invalid_spec(
            &prefix_field("sample_rate_hz"),
            "missing_field",
            "sample_rate_hz is required",
        )
    })?;
    let rate = parse_rational_value(rate_value, &prefix_field("sample_rate_hz"), false)?
        .ok_or_else(|| {
            invalid_spec(
                &prefix_field("sample_rate_hz"),
                "missing_field",
                "sample_rate_hz is required",
            )
        })?;
    let playback_fps = match object.get("playback_fps") {
        None | Some(Value::Null) => None,
        Some(value) => parse_rational_value(value, &prefix_field("playback_fps"), false)?,
    };
    let spec = TimedSamplingSpec {
        track_id,
        start_ms,
        end_ms,
        sample_rate_hz: rate,
        playback_fps,
    };
    let (normalized, targets) = compute_timed_targets(&spec).map_err(|error| {
        if let Some(field) = error
            .details
            .get("field")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            let suffix = field.strip_prefix("timed.").unwrap_or(field.as_str());
            error.with_detail("field", format!("{field_prefix}.{suffix}"))
        } else {
            error
        }
    })?;
    Ok((normalized, targets))
}

pub fn build_timed_sampling_plan(
    version_id: &str,
    spec: &TimedSamplingSpec,
    track: &TimedTrackView,
    tools: &MediaTools,
) -> Result<TimedSamplingPlan, ApiError> {
    if track.kind != TimedTrackKind::Video {
        return Err(no_video_track_error());
    }
    let (mut normalized, targets) = compute_timed_targets(spec)?;
    normalized.track_id = Some(track.track_id.clone());
    Ok(TimedSamplingPlan {
        version_id: version_id.to_string(),
        track_id: track.track_id.clone(),
        time_base: track.time_base,
        spec: normalized,
        start_ms: spec.start_ms,
        end_ms: spec.end_ms,
        target_count: targets.len() as u32,
        targets,
        mapping_policy: MAPPING_POLICY.to_string(),
        extractor: ProcessorRef {
            id: EXTRACTOR_ID.to_string(),
            version: EXTRACTOR_VERSION.to_string(),
        },
        tools: tools.tool_refs(),
    })
}

pub fn map_targets_to_frames(
    plan: &TimedSamplingPlan,
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
) -> Result<Vec<TimedMappedTarget>, ApiError> {
    if frames.is_empty() {
        return Err(no_video_frames_error());
    }
    let mut ordered: Vec<&StoredMediaFrame> = frames.iter().collect();
    ordered.sort_by_key(|frame| (frame.source_pts_ticks, frame.decode_index));
    let width = track
        .width
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid_media_error("video track is missing dimensions"))?;
    let height = track
        .height
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid_media_error("video track is missing dimensions"))?;
    let rotation = track.rotation.unwrap_or(0);
    let (output_width, output_height) = output_canvas_size(width, height, rotation);
    let (logical_display_width, logical_display_height) =
        logical_display_dimensions(width, height, track.sar, rotation);
    let tb = track.time_base;
    let mut mapped = Vec::with_capacity(plan.targets.len());
    for target in &plan.targets {
        // target_ms * time_base_den / (1000 * time_base_num) ticks
        let target_num = i128::from(target.target_time.num)
            .checked_mul(i128::from(tb.den))
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidRequest,
                    "timed target time is out of range",
                )
                .with_detail("reason", "out_of_range")
            })?;
        let target_den = i128::from(target.target_time.den)
            .checked_mul(1000)
            .and_then(|value| value.checked_mul(i128::from(tb.num)))
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::InvalidRequest,
                    "timed target time is out of range",
                )
                .with_detail("reason", "out_of_range")
            })?;
        if target_den <= 0 || target_num < 0 {
            return Err(invalid_media_error("invalid target time"));
        }
        let mut low = 0usize;
        let mut high = ordered.len();
        while low < high {
            let middle = (low + high) / 2;
            let frame = ordered[middle];
            let start_ticks = i128::from(frame.source_pts_ticks)
                .checked_sub(i128::from(track.start_pts))
                .ok_or_else(|| invalid_media_error("timed frame timestamp arithmetic overflow"))?;
            let scaled = start_ticks
                .checked_mul(target_den)
                .ok_or_else(|| invalid_media_error("timed frame timestamp arithmetic overflow"))?;
            if scaled <= target_num {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let selected = if low > 0 {
            ordered[low - 1]
        } else {
            ordered[0]
        };
        mapped.push(TimedMappedTarget {
            index: target.index,
            frame_key: target.frame_key.clone(),
            target_time: target.target_time,
            target_time_ms: target.target_time_ms,
            source_frame_key: selected.frame_key.clone(),
            decode_index: selected.decode_index,
            source_pts_ticks: selected.source_pts_ticks,
            source_pts_time_base: tb,
            output_width,
            output_height,
            logical_display_width,
            logical_display_height,
            rotation,
            sar: track.sar,
        });
    }
    Ok(mapped)
}

// ---------------------------------------------------------------------------
// ffprobe parsing
// ---------------------------------------------------------------------------

fn parse_rational_string(raw: &str) -> Option<Rational> {
    let trimmed = raw.trim();
    let (num_text, den_text) = trimmed
        .split_once('/')
        .or_else(|| trimmed.split_once(':'))?;
    let num: u64 = num_text.trim().parse().ok()?;
    let den: u64 = den_text.trim().parse().ok()?;
    reduce_rational(num, den)
}

fn parse_seconds_ms(raw: &str) -> Option<u64> {
    let secs: f64 = raw.trim().parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some((secs * 1000.0).round().max(0.0) as u64)
}

fn json_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite())
                .map(|v| v.round() as i64)
        })
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn parse_rotation(stream: &Value) -> Option<i64> {
    if let Some(list) = stream.get("side_data_list").and_then(Value::as_array) {
        for entry in list {
            if let Some(value) = entry.get("rotation")
                && let Some(parsed) = json_i64(value)
            {
                return Some(parsed);
            }
        }
    }
    stream
        .get("tags")
        .and_then(|tags| tags.get("rotate"))
        .and_then(|value| value.as_str())
        .and_then(|text| text.trim().parse::<i64>().ok())
}

fn probe_track_geometry(
    stream: &Value,
) -> (Option<u32>, Option<u32>, Option<Rational>, Option<i32>) {
    let width = stream
        .get("width")
        .and_then(Value::as_u64)
        .map(|value| value as u32)
        .filter(|value| *value > 0);
    let height = stream
        .get("height")
        .and_then(Value::as_u64)
        .map(|value| value as u32)
        .filter(|value| *value > 0);
    let sar = stream
        .get("sample_aspect_ratio")
        .and_then(Value::as_str)
        .and_then(parse_rational_string)
        .filter(|ratio| ratio.num > 0 && ratio.den > 0);
    let rotation = parse_rotation(stream).map(normalize_rotation);
    (width, height, sar, rotation)
}

fn track_kind_and_id(
    stream: &Value,
    counts: &mut (u32, u32, u32, u32),
) -> Option<(TimedTrackKind, String)> {
    let kind = match stream.get("codec_type").and_then(Value::as_str)? {
        "video" => TimedTrackKind::Video,
        "audio" => TimedTrackKind::Audio,
        "subtitle" => TimedTrackKind::Subtitle,
        "data" => TimedTrackKind::Data,
        _ => return None,
    };
    let (prefix, ordinal) = match kind {
        TimedTrackKind::Video => {
            let index = counts.0;
            counts.0 += 1;
            ("v", index)
        }
        TimedTrackKind::Audio => {
            let index = counts.1;
            counts.1 += 1;
            ("a", index)
        }
        TimedTrackKind::Subtitle => {
            let index = counts.2;
            counts.2 += 1;
            ("s", index)
        }
        TimedTrackKind::Data => {
            let index = counts.3;
            counts.3 += 1;
            ("d", index)
        }
    };
    Some((kind, format!("{prefix}{ordinal}")))
}

fn is_attached_pic(stream: &Value) -> bool {
    stream
        .get("disposition")
        .and_then(|disposition| disposition.get("attached_pic"))
        .and_then(json_i64)
        .unwrap_or(0)
        == 1
}

fn parse_tracks(streams: &Value, warnings: &mut Vec<ContentWarning>) -> Vec<TimedTrackView> {
    let Some(streams) = streams.as_array() else {
        return Vec::new();
    };
    let mut counts = (0u32, 0u32, 0u32, 0u32);
    let mut tracks = Vec::new();
    for stream in streams {
        if is_attached_pic(stream) {
            continue;
        }
        let Some((kind, track_id)) = track_kind_and_id(stream, &mut counts) else {
            continue;
        };
        let stream_index = stream
            .get("index")
            .and_then(Value::as_u64)
            .unwrap_or(tracks.len() as u64) as u32;
        let codec = stream
            .get("codec_name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let codec_tag = stream
            .get("codec_tag_string")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && *value != "[0][0][0][0]")
            .map(str::to_string);
        let time_base = match stream.get("time_base").and_then(Value::as_str) {
            Some(raw) => match parse_rational_string(raw) {
                Some(ratio) if ratio.num > 0 && ratio.den > 0 => ratio,
                _ => {
                    warnings.push(warning_with(
                        "missing_time_base",
                        "stream time_base is missing or invalid; using 1/1000",
                        json!({"track_id": track_id}),
                    ));
                    Rational::new(1, 1000)
                }
            },
            None => {
                warnings.push(warning_with(
                    "missing_time_base",
                    "stream time_base is missing; using 1/1000",
                    json!({"track_id": track_id}),
                ));
                Rational::new(1, 1000)
            }
        };
        let start_pts = if let Some(value) = stream.get("start_pts").and_then(json_i64) {
            value
        } else if let Some(seconds) = stream
            .get("start_time")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<f64>().ok())
            .filter(|value| value.is_finite())
        {
            (seconds * time_base.den as f64 / time_base.num as f64).round() as i64
        } else {
            warnings.push(warning_with(
                "missing_start_pts",
                "stream start_pts is missing; using 0",
                json!({"track_id": track_id}),
            ));
            0
        };
        let duration_seconds = stream
            .get("duration")
            .and_then(Value::as_str)
            .and_then(parse_seconds_ms);
        let duration_pts = stream.get("duration_ts").and_then(json_i64).or_else(|| {
            stream
                .get("duration")
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map(|seconds| {
                    (seconds * time_base.den as f64 / time_base.num as f64).round() as i64
                })
        });
        let duration_ms = duration_seconds.or_else(|| {
            duration_pts.map(|ticks| {
                let ms = i128::from(ticks) * i128::from(time_base.num) * 1000
                    / i128::from(time_base.den);
                ms.max(0).min(i128::from(u64::MAX)) as u64
            })
        });
        let frame_rate = stream
            .get("avg_frame_rate")
            .and_then(Value::as_str)
            .and_then(parse_rational_string)
            .filter(|ratio| ratio.num > 0 && ratio.den > 0)
            .or_else(|| {
                stream
                    .get("r_frame_rate")
                    .and_then(Value::as_str)
                    .and_then(parse_rational_string)
                    .filter(|ratio| ratio.num > 0 && ratio.den > 0)
            });
        let (width, height, sar, rotation) = if kind == TimedTrackKind::Video {
            probe_track_geometry(stream)
        } else {
            (None, None, None, None)
        };
        let (display_width, display_height) = match (width, height) {
            (Some(w), Some(h)) => {
                let (dw, dh) = logical_display_dimensions(w, h, sar, rotation.unwrap_or(0));
                (Some(dw), Some(dh))
            }
            _ => (None, None),
        };
        if kind == TimedTrackKind::Video
            && let Some(raw_rotation) = parse_rotation(stream)
        {
            let raw_mod = raw_rotation.rem_euclid(360);
            if !matches!(raw_mod, 0 | 90 | 180 | 270) {
                warnings.push(warning_with(
                    "unsupported_rotation",
                    "non-quarter-turn display rotation was normalized to 0",
                    json!({
                        "track_id": track_id,
                        "raw_rotation": raw_rotation,
                        "rotation": 0
                    }),
                ));
            }
        }
        let language = stream
            .get("tags")
            .and_then(|tags| tags.get("language"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let metadata = stream.get("tags").cloned().unwrap_or_else(|| json!({}));
        tracks.push(TimedTrackView {
            track_id,
            stream_index,
            kind,
            codec,
            codec_tag,
            time_base,
            start_pts,
            duration_pts,
            duration_ms,
            frame_rate,
            width,
            height,
            sar,
            rotation,
            display_width,
            display_height,
            language,
            metadata,
        });
    }
    tracks.sort_by_key(|track| track.stream_index);
    tracks
}

fn parse_frame_pts(frame: &Value, time_base: Rational) -> Option<i64> {
    if let Some(value) = frame.get("best_effort_timestamp").and_then(json_i64) {
        return Some(value);
    }
    if let Some(value) = frame.get("pts").and_then(json_i64) {
        return Some(value);
    }
    frame
        .get("pts_time")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(|seconds| (seconds * time_base.den as f64 / time_base.num as f64).round() as i64)
}

fn parse_frame_duration(frame: &Value) -> Option<i64> {
    frame
        .get("duration")
        .and_then(json_i64)
        .or_else(|| frame.get("pkt_duration").and_then(json_i64))
        .filter(|value| *value > 0)
}

fn run_probe_frames(
    path: &Path,
    track: &TimedTrackView,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<(Vec<StoredMediaFrame>, Vec<ContentWarning>), ProbeFailure> {
    let Some(ffprobe_path) = tools.ffprobe.path.as_ref() else {
        return Err(ProbeFailure::tool_missing("ffprobe"));
    };
    let args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-select_streams".into(),
        track.stream_index.to_string().into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-print_format".into(),
        "json".into(),
        "-show_frames".into(),
        "-show_entries".into(),
        "frame=pts,best_effort_timestamp,pts_time,duration,pkt_duration,key_frame".into(),
        path.as_os_str().to_os_string(),
    ];
    let output = tools::run_tool_streaming(
        Path::new(ffprobe_path),
        &args,
        temp_dir,
        FRAME_PROBE_TIMEOUT_MS,
        MAX_FRAME_PROBE_BYTES,
    )
    .map_err(|failure| {
        if failure.timed_out {
            ProbeFailure::message("ffprobe frame scan timed out")
        } else if failure.output_too_large {
            ProbeFailure::message("ffprobe frame scan exceeds output limit")
        } else {
            ProbeFailure::message(format!(
                "failed to scan frames: {} {}",
                failure.message, failure.stderr
            ))
        }
    })?;
    if output.status != 0 {
        return Err(ProbeFailure::message(format!(
            "ffprobe frame scan failed: {}",
            output.stderr
        )));
    }
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| ProbeFailure::message("ffprobe frame scan returned invalid JSON"))?;
    let Some(array) = value.get("frames").and_then(Value::as_array) else {
        return Err(ProbeFailure::message(
            "ffprobe frame scan returned no frames array",
        ));
    };
    let mut warnings = Vec::new();
    let mut frames = Vec::with_capacity(array.len().min(MAX_MEDIA_FRAMES_PER_TRACK));
    let mut truncated = false;
    let mut missing_pts = false;
    for (index, frame) in array.iter().enumerate() {
        if frames.len() >= MAX_MEDIA_FRAMES_PER_TRACK {
            truncated = true;
            break;
        }
        let Some(pts) = parse_frame_pts(frame, track.time_base) else {
            missing_pts = true;
            continue;
        };
        let decode_index = index as u32;
        frames.push(StoredMediaFrame {
            track_id: track.track_id.clone(),
            frame_key: format!("f{decode_index:04}"),
            decode_index,
            source_pts_ticks: pts,
            duration_ticks: parse_frame_duration(frame),
            keyframe: frame.get("key_frame").and_then(Value::as_u64) == Some(1),
            sample_roles: Vec::new(),
            width: track.width,
            height: track.height,
            display_width: track.display_width,
            display_height: track.display_height,
            rotation: track.rotation,
            sar: track.sar,
            pixel_sha256: None,
            png_cache_key: None,
        });
    }
    if truncated {
        warnings.push(warning_with(
            "media_frame_limit",
            "frame scan exceeded the per-track frame limit; later frames were dropped",
            json!({"max_frames": MAX_MEDIA_FRAMES_PER_TRACK, "track_id": track.track_id}),
        ));
    }
    if missing_pts {
        warnings.push(warning_with(
            "missing_frame_pts",
            "some frames had no timestamp and were skipped",
            json!({"track_id": track.track_id}),
        ));
    }
    Ok((frames, warnings))
}

struct ProbeFailure {
    tool_missing: Option<String>,
    message: String,
}

impl ProbeFailure {
    fn tool_missing(tool: &str) -> Self {
        Self {
            tool_missing: Some(tool.to_string()),
            message: format!("{tool} is not available"),
        }
    }

    fn message(message: impl Into<String>) -> Self {
        Self {
            tool_missing: None,
            message: message.into(),
        }
    }
}

fn run_probe_streams(
    path: &Path,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<Value, ProbeFailure> {
    let Some(ffprobe_path) = tools.ffprobe.path.as_ref() else {
        return Err(ProbeFailure::tool_missing("ffprobe"));
    };
    let args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-print_format".into(),
        "json".into(),
        "-show_format".into(),
        "-show_streams".into(),
        path.as_os_str().to_os_string(),
    ];
    let output = tools::run_tool_streaming(
        Path::new(ffprobe_path),
        &args,
        temp_dir,
        PROBE_TIMEOUT_MS,
        MAX_STREAM_PROBE_BYTES,
    )
    .map_err(|failure| {
        if failure.timed_out {
            ProbeFailure::message("ffprobe stream probe timed out")
        } else if failure.output_too_large {
            ProbeFailure::message("ffprobe stream probe exceeds output limit")
        } else {
            ProbeFailure::message(format!(
                "failed to probe media: {} {}",
                failure.message, failure.stderr
            ))
        }
    })?;
    if output.status != 0 {
        return Err(ProbeFailure::message(format!(
            "ffprobe rejected the media: {}",
            output.stderr
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|_| ProbeFailure::message("ffprobe returned invalid JSON"))
}

fn library_root_from_temp_dir(temp_dir: &Path) -> Option<PathBuf> {
    let parent = temp_dir.parent()?;
    if parent.file_name().and_then(|name| name.to_str()) == Some("tmp") {
        parent.parent().map(Path::to_path_buf)
    } else {
        Some(temp_dir.to_path_buf())
    }
}

/// Parses a timed media package (probe-only, never decodes to PNG). Tool
/// absence degrades to `tool_missing`; invalid media produces a `failed`
/// profile and remains readable/exportable.
pub fn parse_timed_media(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    _files: &[PackageFile],
    temp_dir: &Path,
) -> Result<ParsedContent, ApiError> {
    let mut parsed = ParsedContent::new(
        AssetClass::TimedMedia,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let library_root = library_root_from_temp_dir(temp_dir);
    let tools = tools::probe_media_tools(library_root.as_deref());
    parsed.tools = tools.tool_views();
    parsed.limitations = vec![
        "timed sampling previews use previews.timed".to_string(),
        "audio audition uses content.audition; transcription runs as an analysis task".to_string(),
    ];
    parsed.statistics = json!({
        "primary_mime": primary.mime,
        "primary_size_bytes": primary.size_bytes,
        "primary_sha256": primary.sha256,
    });
    if !tools.ffprobe_available() {
        parsed.parse_state = ContentParseState::ToolMissing;
        parsed.preview_state = ContentPreviewState::ToolMissing;
        for tool in ["ffprobe", "ffmpeg"] {
            let available = if tool == "ffprobe" {
                tools.ffprobe_available()
            } else {
                tools.ffmpeg_available()
            };
            if !available {
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    format!("{tool} is not available; timed metadata parsing is unavailable and the source file remains readable and exportable"),
                    json!({"tool": tool}),
                ));
            }
        }
        return Ok(parsed);
    }
    let work_dir = temp_dir.join(format!("timed-probe-{}", uuid::Uuid::new_v4()));
    if fs::create_dir_all(&work_dir).is_err() {
        return Err(db::internal_error(
            "timed probe dir",
            "failed to create timed probe work directory",
        ));
    }
    type ProbeParts = (
        TimedTrackView,
        Vec<TimedTrackView>,
        Vec<StoredMediaFrame>,
        Vec<ContentWarning>,
        Value,
    );
    let result = (|| -> Result<ProbeParts, ProbeFailure> {
        let extension = primary
            .relative_path
            .rsplit('.')
            .next()
            .filter(|ext| {
                !ext.is_empty()
                    && ext.len() <= 8
                    && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let input_path = work_dir.join(format!("input.{extension}"));
        fs::write(&input_path, &primary.bytes).map_err(|error| {
            ProbeFailure::message(format!("failed to stage probe input: {error}"))
        })?;
        let value = run_probe_streams(&input_path, &tools, temp_dir)?;
        let mut warnings = Vec::new();
        let mut tracks = parse_tracks(value.get("streams").unwrap_or(&Value::Null), &mut warnings);
        if tracks.is_empty() {
            return Err(ProbeFailure::message(
                "ffprobe reported no recognizable media tracks",
            ));
        }
        let format = value.get("format").cloned().unwrap_or_else(|| json!({}));
        let container = format
            .get("format_name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let container_duration_ms = format
            .get("duration")
            .and_then(Value::as_str)
            .and_then(parse_seconds_ms);
        if let Some(fallback_ms) = container_duration_ms {
            for track in tracks.iter_mut() {
                if track.duration_ms.is_none() {
                    track.duration_ms = Some(fallback_ms);
                    warnings.push(warning_with(
                        "missing_stream_duration",
                        "stream duration is missing; using container duration",
                        json!({"track_id": track.track_id, "duration_ms": fallback_ms}),
                    ));
                }
            }
        }
        let mut duration_ms = container_duration_ms;
        if duration_ms.is_none() {
            duration_ms = tracks.iter().filter_map(|track| track.duration_ms).max();
        }
        let mut media_frames = Vec::new();
        let mut frame_probe_failed = false;
        if let Some(video_track) = tracks
            .iter()
            .find(|track| track.kind == TimedTrackKind::Video)
        {
            match run_probe_frames(&input_path, video_track, &tools, temp_dir) {
                Ok((frames, frame_warnings)) => {
                    media_frames = frames;
                    warnings.extend(frame_warnings);
                }
                Err(failure) => {
                    frame_probe_failed = true;
                    warnings.push(warning_with(
                        "frame_probe_failed",
                        "video frame scan failed; timed previews cannot map frames",
                        json!({"track_id": video_track.track_id, "detail": failure.message}),
                    ));
                }
            }
        } else {
            warnings.push(warning("no_video_track", "media contains no video track"));
        }
        let video_track_count = tracks
            .iter()
            .filter(|track| track.kind == TimedTrackKind::Video)
            .count();
        let audio_track_count = tracks
            .iter()
            .filter(|track| track.kind == TimedTrackKind::Audio)
            .count();
        let statistics = json!({
            "primary_mime": primary.mime,
            "primary_size_bytes": primary.size_bytes,
            "primary_sha256": primary.sha256,
            "container": container,
            "duration_ms": duration_ms,
            "track_count": tracks.len(),
            "video_track_count": video_track_count,
            "audio_track_count": audio_track_count,
            "frame_count": media_frames.len(),
            "frame_probe_failed": frame_probe_failed,
        });
        let default_video = tracks
            .iter()
            .find(|track| track.kind == TimedTrackKind::Video)
            .cloned()
            .unwrap_or_else(|| tracks[0].clone());
        Ok((default_video, tracks, media_frames, warnings, statistics))
    })();
    let _ = fs::remove_dir_all(&work_dir);
    match result {
        Ok((_default_video, tracks, media_frames, warnings, statistics)) => {
            let has_video = tracks
                .iter()
                .any(|track| track.kind == TimedTrackKind::Video);
            let has_frames = !media_frames.is_empty();
            let frame_probe_failed = statistics
                .get("frame_probe_failed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            parsed.tracks = tracks;
            parsed.media_frames = media_frames;
            parsed.warnings = warnings;
            parsed.statistics = statistics;
            if !tools.ffmpeg_available() {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "ffmpeg is not available; timed previews and frame extraction are unavailable",
                    json!({"tool": "ffmpeg"}),
                ));
            } else if !has_video {
                parsed.parse_state = ContentParseState::Parsed;
                parsed.preview_state = ContentPreviewState::Partial;
            } else if frame_probe_failed || !has_frames {
                parsed.parse_state = ContentParseState::Partial;
                parsed.preview_state = ContentPreviewState::Partial;
                if has_video && !has_frames && !frame_probe_failed {
                    parsed.warnings.push(warning_with(
                        "no_video_frames",
                        "video track reported no frames",
                        json!({}),
                    ));
                }
            } else {
                parsed.parse_state = ContentParseState::Parsed;
                parsed.preview_state = ContentPreviewState::Ready;
            }
            Ok(parsed)
        }
        Err(failure) => {
            if let Some(tool) = failure.tool_missing {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "a required external media tool is not available",
                    json!({"tool": tool}),
                ));
            } else if !tools.ffmpeg_available() {
                parsed.parse_state = ContentParseState::ToolMissing;
                parsed.preview_state = ContentPreviewState::ToolMissing;
                parsed.warnings.push(warning_with(
                    "tool_missing",
                    "ffmpeg is not available; timed previews and frame extraction are unavailable",
                    json!({"tool": "ffmpeg"}),
                ));
                parsed.warnings.push(warning_with(
                    "timed_probe_failed",
                    "media probe failed; the source file remains readable and exportable",
                    json!({"detail": failure.message}),
                ));
            } else {
                parsed.parse_state = ContentParseState::Failed;
                parsed.preview_state = ContentPreviewState::Failed;
                parsed.warnings.push(warning_with(
                    "timed_probe_failed",
                    "media probe failed; the source file remains readable and exportable",
                    json!({"detail": failure.message}),
                ));
            }
            Ok(parsed)
        }
    }
}

// ---------------------------------------------------------------------------
// Storage helpers
// ---------------------------------------------------------------------------

fn track_kind_from_str(text: &str) -> Option<TimedTrackKind> {
    match text {
        "video" => Some(TimedTrackKind::Video),
        "audio" => Some(TimedTrackKind::Audio),
        "subtitle" => Some(TimedTrackKind::Subtitle),
        "data" => Some(TimedTrackKind::Data),
        _ => None,
    }
}

pub(crate) fn insert_timed_derived_tx(
    conn: &Connection,
    version_id: &str,
    tracks: &[TimedTrackView],
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    db::map_db(
        "timed frames delete",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    db::map_db(
        "timed tracks delete",
        conn.execute(
            "DELETE FROM timed_tracks WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    for track in tracks {
        let metadata_json = crate::store::canonical_json(&track.metadata);
        db::map_db(
            "timed track insert",
            conn.execute(
                "INSERT INTO timed_tracks(
                    version_id, track_id, stream_index, kind, codec, codec_tag,
                    time_base_num, time_base_den, start_pts, duration_pts, duration_ms,
                    frame_rate_num, frame_rate_den, width, height, sar_num, sar_den,
                    rotation, display_width, display_height, language, metadata_json,
                    created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                           ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
                params![
                    version_id,
                    track.track_id,
                    i64::from(track.stream_index),
                    track.kind.as_str(),
                    track.codec,
                    track.codec_tag,
                    track.time_base.num as i64,
                    track.time_base.den as i64,
                    track.start_pts,
                    track.duration_pts,
                    track.duration_ms.map(|value| value as i64),
                    track.frame_rate.map(|ratio| ratio.num as i64),
                    track.frame_rate.map(|ratio| ratio.den as i64),
                    track.width.map(i64::from),
                    track.height.map(i64::from),
                    track.sar.map(|ratio| ratio.num as i64),
                    track.sar.map(|ratio| ratio.den as i64),
                    track.rotation.map(i64::from),
                    track.display_width.map(i64::from),
                    track.display_height.map(i64::from),
                    track.language,
                    metadata_json,
                    now_text,
                ],
            ),
        )?;
    }
    insert_media_frames_tx(conn, version_id, frames, now_text)
}

pub(crate) fn insert_media_frames_tx(
    conn: &Connection,
    version_id: &str,
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    for frame in frames {
        db::map_db(
            "media frame insert",
            conn.execute(
                "INSERT OR REPLACE INTO media_frames(
                    version_id, track_id, frame_key, decode_index, source_pts_ticks,
                    duration_ticks, keyframe, sample_roles_json, width, height,
                    display_width, display_height, rotation, sar_num, sar_den,
                    pixel_sha256, png_cache_key, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                           ?15, ?16, ?17, ?18)",
                params![
                    version_id,
                    frame.track_id,
                    frame.frame_key,
                    i64::from(frame.decode_index),
                    frame.source_pts_ticks,
                    frame.duration_ticks,
                    if frame.keyframe { 1i64 } else { 0i64 },
                    frame.sample_roles_json(),
                    frame.width.map(i64::from),
                    frame.height.map(i64::from),
                    frame.display_width.map(i64::from),
                    frame.display_height.map(i64::from),
                    frame.rotation.map(i64::from),
                    frame.sar.map(|ratio| ratio.num as i64),
                    frame.sar.map(|ratio| ratio.den as i64),
                    frame.pixel_sha256,
                    frame.png_cache_key,
                    now_text,
                ],
            ),
        )?;
    }
    Ok(())
}

pub fn replace_media_frames_tx(
    conn: &Connection,
    version_id: &str,
    track_id: &str,
    frames: &[StoredMediaFrame],
    now_text: &str,
) -> Result<(), ApiError> {
    db::map_db(
        "media frames track delete",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id = ?1 AND track_id = ?2",
            params![version_id, track_id],
        ),
    )?;
    insert_media_frames_tx(conn, version_id, frames, now_text)
}

pub fn load_timed_tracks(
    conn: &Connection,
    version_id: &str,
) -> Result<Vec<TimedTrackView>, ApiError> {
    let mut statement = db::map_db(
        "timed tracks prepare",
        conn.prepare(
            "SELECT track_id, stream_index, kind, codec, codec_tag, time_base_num,
                    time_base_den, start_pts, duration_pts, duration_ms, frame_rate_num,
                    frame_rate_den, width, height, sar_num, sar_den, rotation,
                    display_width, display_height, language, metadata_json
             FROM timed_tracks WHERE version_id = ?1
             ORDER BY stream_index ASC, track_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<i64>>(14)?,
                row.get::<_, Option<i64>>(15)?,
                row.get::<_, Option<i64>>(16)?,
                row.get::<_, Option<i64>>(17)?,
                row.get::<_, Option<i64>>(18)?,
                row.get::<_, Option<String>>(19)?,
                row.get::<_, String>(20)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("timed tracks query", rows)?;
    let mut tracks = Vec::with_capacity(rows.len());
    for (
        track_id,
        stream_index,
        kind_text,
        codec,
        codec_tag,
        tb_num,
        tb_den,
        start_pts,
        duration_pts,
        duration_ms,
        fr_num,
        fr_den,
        width,
        height,
        sar_num,
        sar_den,
        rotation,
        display_width,
        display_height,
        language,
        metadata_json,
    ) in rows
    {
        let Some(kind) = track_kind_from_str(&kind_text) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid timed track kind",
            ));
        };
        if tb_num <= 0 || tb_den <= 0 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid timed track time base",
            ));
        }
        let frame_rate = match (fr_num, fr_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        let sar = match (sar_num, sar_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        let metadata: Value = serde_json::from_str(&metadata_json).unwrap_or_else(|_| json!({}));
        tracks.push(TimedTrackView {
            track_id,
            stream_index: stream_index.max(0) as u32,
            kind,
            codec,
            codec_tag,
            time_base: Rational {
                num: tb_num as u64,
                den: tb_den as u64,
            },
            start_pts,
            duration_pts,
            duration_ms: duration_ms.map(|value| value.max(0) as u64),
            frame_rate,
            width: width.map(|value| value.max(0) as u32),
            height: height.map(|value| value.max(0) as u32),
            sar,
            rotation: rotation.map(|value| value as i32),
            display_width: display_width.map(|value| value.max(0) as u32),
            display_height: display_height.map(|value| value.max(0) as u32),
            language,
            metadata,
        });
    }
    Ok(tracks)
}

pub fn load_media_frames(
    conn: &Connection,
    version_id: &str,
    track_id: &str,
) -> Result<Vec<StoredMediaFrame>, ApiError> {
    let mut statement = db::map_db(
        "media frames prepare",
        conn.prepare(
            "SELECT track_id, frame_key, decode_index, source_pts_ticks, duration_ticks,
                    keyframe, sample_roles_json, width, height, display_width,
                    display_height, rotation, sar_num, sar_den, pixel_sha256, png_cache_key
             FROM media_frames WHERE version_id = ?1 AND track_id = ?2
             ORDER BY decode_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id, track_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, Option<String>>(15)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("media frames query", rows)?;
    let mut frames = Vec::with_capacity(rows.len());
    for (
        track_id,
        frame_key,
        decode_index,
        source_pts_ticks,
        duration_ticks,
        keyframe,
        sample_roles_json,
        width,
        height,
        display_width,
        display_height,
        rotation,
        sar_num,
        sar_den,
        pixel_sha256,
        png_cache_key,
    ) in rows
    {
        let sar = match (sar_num, sar_den) {
            (Some(num), Some(den)) if num > 0 && den > 0 => Some(Rational {
                num: num as u64,
                den: den as u64,
            }),
            _ => None,
        };
        frames.push(StoredMediaFrame {
            track_id: track_id.clone(),
            frame_key,
            decode_index: decode_index.max(0) as u32,
            source_pts_ticks,
            duration_ticks,
            keyframe: keyframe != 0,
            sample_roles: StoredMediaFrame::from_sample_roles_json(&sample_roles_json),
            width: width.map(|value| value.max(0) as u32),
            height: height.map(|value| value.max(0) as u32),
            display_width: display_width.map(|value| value.max(0) as u32),
            display_height: display_height.map(|value| value.max(0) as u32),
            rotation: rotation.map(|value| value as i32),
            sar,
            pixel_sha256,
            png_cache_key,
        });
    }
    Ok(frames)
}

pub fn default_video_track(tracks: &[TimedTrackView]) -> Option<&TimedTrackView> {
    tracks
        .iter()
        .find(|track| track.kind == TimedTrackKind::Video)
}

pub fn resolve_video_track<'a>(
    tracks: &'a [TimedTrackView],
    track_id: Option<&str>,
) -> Result<&'a TimedTrackView, ApiError> {
    match track_id {
        Some(id) => {
            let Some(track) = tracks.iter().find(|track| track.track_id == id) else {
                return Err(invalid_spec(
                    "timed.track_id",
                    "track_not_found",
                    "timed track does not exist",
                ));
            };
            if track.kind != TimedTrackKind::Video {
                return Err(no_video_track_error());
            }
            Ok(track)
        }
        None => default_video_track(tracks).ok_or_else(no_video_track_error),
    }
}

// ---------------------------------------------------------------------------
// Resolution with lazy re-probe (outside database locks)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ResolvedTimedTrack {
    pub track: TimedTrackView,
    pub frames: Vec<StoredMediaFrame>,
    pub tools: MediaTools,
    pub format_id: String,
}

pub(crate) fn timed_temp_dir(state: &CoreState) -> PathBuf {
    state.library.root().join("tmp").join("content")
}

pub fn primary_blob_path(
    state: &CoreState,
    version: &VersionRow,
) -> Result<(PathBuf, String), ApiError> {
    let primary = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let path = blob::blob_path(state.library.root(), &primary.blob_sha256);
    Ok((path, primary.blob_sha256.clone()))
}

/// Ensures the version profile/tracks are derived and returns a video track
/// with its frame table. Probing runs outside database locks; derived results
/// are persisted in a short transaction.
pub fn resolve_timed_track(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    track_id: Option<&str>,
) -> Result<ResolvedTimedTrack, ApiError> {
    let (asset, version_class) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let version_class = assets::asset_class_for_version(&conn, version)?;
        (asset, version_class)
    };
    if version_class != AssetClass::TimedMedia {
        return Err(
            ApiError::new(ErrorCode::UnsupportedType, "asset is not timed media")
                .with_detail("reason", "unsupported_asset_class")
                .with_detail("asset_class", assets::asset_class_as_str(version_class)),
        );
    }
    let (stored, _) = crate::content::ensure_profile(state, &asset, version)?;
    let library_root = state.library.root().to_path_buf();
    let tools = tools::probe_media_tools(Some(&library_root));
    match stored.profile.parse_state {
        ContentParseState::ToolMissing | ContentParseState::Unsupported => {
            if !tools.ffprobe_available() {
                return Err(tool_missing_error("ffprobe"));
            }
            return Err(tool_missing_error("ffmpeg"));
        }
        ContentParseState::Failed => {
            return Err(invalid_media_error(
                "media probe failed; timed preview is unavailable",
            ));
        }
        _ => {}
    }
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let tracks = {
        let conn = state.db.lock();
        load_timed_tracks(&conn, &version.version_id)?
    };
    if tracks.is_empty() {
        if !tools.ffprobe_available() {
            return Err(tool_missing_error("ffprobe"));
        }
        return Err(no_video_track_error());
    }
    let track = resolve_video_track(&tracks, track_id)?.clone();
    let mut frames = {
        let conn = state.db.lock();
        load_media_frames(&conn, &version.version_id, &track.track_id)?
    };
    if frames.is_empty() {
        if !tools.ffprobe_available() {
            return Err(tool_missing_error("ffprobe"));
        }
        let (blob_path, _) = primary_blob_path(state, version)?;
        if fs::symlink_metadata(&blob_path).is_err() {
            return Err(ApiError::new(ErrorCode::Internal, "source blob is missing"));
        }
        let temp_dir = timed_temp_dir(state);
        let (probed, _warnings) =
            run_probe_frames(&blob_path, &track, &tools, &temp_dir).map_err(|failure| {
                if let Some(tool) = failure.tool_missing {
                    tool_missing_error(&tool)
                } else {
                    invalid_media_error(failure.message)
                }
            })?;
        if probed.is_empty() {
            return Err(no_video_frames_error());
        }
        let now_text = now_rfc3339();
        {
            let mut conn = state.db.lock();
            let tx = db::map_db("transaction begin", conn.transaction())?;
            replace_media_frames_tx(
                &tx,
                &version.version_id,
                &track.track_id,
                &probed,
                &now_text,
            )?;
            db::map_db("transaction commit", tx.commit())?;
        }
        frames = probed;
    }
    Ok(ResolvedTimedTrack {
        track,
        frames,
        tools,
        format_id: stored.profile.format_id,
    })
}

/// Probes tracks/frames for a timed version without requiring an existing
/// profile row (used by export and save-as preflight outside transactions).
pub fn probe_version_timed_tracks(
    state: &CoreState,
    asset: &assets::AssetRow,
    version: &VersionRow,
    track_id: Option<&str>,
) -> Result<ResolvedTimedTrack, ApiError> {
    resolve_timed_track(state, &asset.asset_id, version, track_id)
}

// ---------------------------------------------------------------------------
// Timed preview ("previews.timed")
// ---------------------------------------------------------------------------

fn preview_layout_params() -> processor::LayoutParams {
    processor::LayoutParams::default()
}

fn validate_timed_preview_kind(kind: PreviewKind) -> Result<PreviewKind, ApiError> {
    match kind {
        PreviewKind::Filmstrip | PreviewKind::ContactSheet => Ok(kind),
        _ => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed previews support filmstrip or contact_sheet only",
        )
        .with_detail("field", "kind")
        .with_detail("reason", "unsupported_preview_kind")),
    }
}

fn timed_preview_columns(
    kind: PreviewKind,
    columns_param: Option<u32>,
    target_count: u32,
) -> Result<u32, ApiError> {
    match kind {
        PreviewKind::Filmstrip => {
            if columns_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "columns is not allowed for filmstrip previews",
                )
                .with_detail("field", "columns")
                .with_detail("reason", "columns_not_allowed"));
            }
            Ok(target_count.max(1))
        }
        PreviewKind::ContactSheet => match columns_param {
            Some(columns) if (1..=16).contains(&columns) => Ok(columns),
            Some(_) => Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "columns must be between 1 and 16",
            )
            .with_detail("field", "columns")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", 16)),
            None => Ok(4),
        },
        _ => Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "timed previews support filmstrip or contact_sheet only",
        )
        .with_detail("field", "kind")
        .with_detail("reason", "unsupported_preview_kind")),
    }
}

fn timed_frame_fingerprint(
    blob_sha256: &str,
    version_id: &str,
    track_id: &str,
    target: &TimedMappedTarget,
    pixel_sha256: &str,
) -> String {
    let text = format!(
        "shiori-timed-frame-fingerprint-v1\n{blob_sha256}\n{version_id}\n{track_id}\n{}\n{}/{}\nsource={}\npts={}\ntb={}/{}\npixel={pixel_sha256}",
        target.frame_key,
        target.target_time.num,
        target.target_time.den,
        target.source_frame_key,
        target.source_pts_ticks,
        target.source_pts_time_base.num,
        target.source_pts_time_base.den,
    );
    format!("fp1_{}", sha256_hex(text.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
fn timed_preview_cache_key(
    asset_id: &str,
    version_id: &str,
    blob_sha256: &str,
    track: &TimedTrackView,
    plan: &TimedSamplingPlan,
    mapped: &[TimedMappedTarget],
    kind: PreviewKind,
    background: PreviewBackground,
    columns: u32,
    layout: &processor::LayoutParams,
    tools: &MediaTools,
) -> Value {
    let targets: Vec<Value> = mapped
        .iter()
        .map(|target| {
            json!({
                "index": target.index,
                "frame_key": target.frame_key,
                "target_time": {"num": target.target_time.num, "den": target.target_time.den},
                "source_frame_key": target.source_frame_key,
                "decode_index": target.decode_index,
                "source_pts_ticks": target.source_pts_ticks,
                "source_pts_time_base": {"num": target.source_pts_time_base.num, "den": target.source_pts_time_base.den},
                "output_size": {"width": target.output_width, "height": target.output_height},
            })
        })
        .collect();
    let tool_entries: Vec<Value> = tools
        .tool_refs()
        .into_iter()
        .map(|tool| json!({"id": tool.id, "version": tool.version}))
        .collect();
    json!({
        "cache_kind": "timed_preview",
        "processor": {"id": TIMED_PREVIEW_PROCESSOR_ID, "version": TIMED_PREVIEW_PROCESSOR_VERSION},
        "extractor": {"id": EXTRACTOR_ID, "version": EXTRACTOR_VERSION},
        "preview_kind": processor::kind_as_str(kind),
        "background": crate::preview::background_as_str(background),
        "asset_id": asset_id,
        "version_id": version_id,
        "blob_sha256": blob_sha256,
        "track_id": track.track_id,
        "track_geometry": {
            "width": track.width,
            "height": track.height,
            "display_width": track.display_width,
            "display_height": track.display_height,
            "rotation": track.rotation,
            "sar": track.sar.map(|ratio| json!({"num": ratio.num, "den": ratio.den})),
            "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        },
        "plan": {
            "spec": plan.spec,
            "start_ms": plan.start_ms,
            "end_ms": plan.end_ms,
            "target_count": plan.target_count,
            "targets": plan.targets,
            "mapping_policy": plan.mapping_policy,
        },
        "frames": targets,
        "columns": columns,
        "margin": layout.margin,
        "gap": layout.gap,
        "label_height": layout.label_height,
        "tools": tool_entries,
    })
}

fn timed_render_frames(manifest: &PreviewManifest) -> Vec<RenderFrame> {
    manifest
        .frames
        .iter()
        .map(|frame| RenderFrame {
            label: frame.label,
            empty: frame.empty,
            source_file: FileRole::Primary,
            source_file_ordinal: frame.index,
            source_rect: frame.source_rect,
            preview_rect: frame.preview_rect,
            rotated: false,
            trim: None,
        })
        .collect()
}

fn build_timed_preview_bytes(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    spec: &TimedSamplingSpec,
    kind: PreviewKind,
    columns_param: Option<u32>,
    background: PreviewBackground,
) -> Result<(PreviewManifest, Vec<u8>), ApiError> {
    let resolved = resolve_timed_track(state, asset_id, version, spec.track_id.as_deref())?;
    let plan =
        build_timed_sampling_plan(&version.version_id, spec, &resolved.track, &resolved.tools)?;
    let mapped = map_targets_to_frames(&plan, &resolved.track, &resolved.frames)?;
    let columns = timed_preview_columns(kind, columns_param, plan.target_count)?;
    let layout_params = preview_layout_params();
    let layout_request = LayoutRequest {
        kind,
        background,
        columns,
        frames: mapped
            .iter()
            .map(|target| FrameLayoutInput {
                frame_key: target.frame_key.clone(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: target.output_width,
                    height: target.output_height,
                },
                display_size: Size {
                    width: target.output_width,
                    height: target.output_height,
                },
            })
            .collect(),
    };
    let layout = processor::compute_layout_for_preview(layout_params, &layout_request)?;
    let render_frames: Vec<RenderFrame> = mapped
        .iter()
        .enumerate()
        .map(|(index, target)| RenderFrame {
            label: index as u32 + 1,
            empty: false,
            source_file: FileRole::Primary,
            source_file_ordinal: index as u32,
            source_rect: Rect {
                x: 0,
                y: 0,
                width: target.output_width,
                height: target.output_height,
            },
            preview_rect: layout.frames[index],
            rotated: false,
            trim: None,
        })
        .collect();
    let mut canvas = LayoutRenderCanvas::new(
        layout_params,
        kind,
        background,
        layout.clone(),
        render_frames,
    )?;
    let (blob_path, blob_sha256) = primary_blob_path(state, version)?;
    let cache_key = timed_preview_cache_key(
        asset_id,
        &version.version_id,
        &blob_sha256,
        &resolved.track,
        &plan,
        &mapped,
        kind,
        background,
        columns,
        &layout_params,
        &resolved.tools,
    );
    let preview_id = crate::preview::preview_id_from_key("pv_", &cache_key);
    let time_base = resolved.track.time_base;
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, target) in mapped.iter().enumerate() {
        groups.entry(target.decode_index).or_default().push(index);
    }
    let mut frames: Vec<Option<PreviewFrame>> = (0..mapped.len()).map(|_| None).collect();
    let temp_dir = timed_temp_dir(state);
    let extracted = stream_frames_for_mapping(
        &blob_path,
        &resolved.track,
        &resolved.frames,
        &mapped,
        &resolved.tools,
        &temp_dir,
        || Ok(()),
        |source| {
            let decode_index = source.frame.decode_index;
            let indices = groups.get(&decode_index).ok_or_else(|| {
                db::internal_error("timed preview", "extracted frame has no target")
            })?;
            let pixels = &source.pixels;
            let render_source = RenderSource {
                role: FileRole::Primary,
                ordinal: 0,
                width: pixels.width,
                height: pixels.height,
                rgba: &pixels.rgba,
            };
            for &index in indices {
                let target = &mapped[index];
                if target.output_width != pixels.width || target.output_height != pixels.height {
                    return Err(db::internal_error(
                        "timed preview",
                        "extracted frame dimensions do not match the target canvas",
                    ));
                }
                canvas.draw_frame(index, &render_source)?;
                frames[index] = Some(PreviewFrame {
                    index: index as u32,
                    label: index as u32 + 1,
                    frame_key: target.frame_key.clone(),
                    empty: false,
                    time_ms: Some(target.target_time_ms),
                    source_rect: Rect {
                        x: 0,
                        y: 0,
                        width: target.output_width,
                        height: target.output_height,
                    },
                    preview_rect: layout.frames[index],
                    fingerprint: timed_frame_fingerprint(
                        &blob_sha256,
                        &version.version_id,
                        &resolved.track.track_id,
                        target,
                        &source.pixel_sha256,
                    ),
                    pixel_sha256: source.pixel_sha256.clone(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: 0,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    target_time: Some(target.target_time),
                    target_time_ms: Some(target.target_time_ms),
                    source_pts_ticks: Some(target.source_pts_ticks),
                    source_pts_time_base: Some(target.source_pts_time_base),
                    source_frame_key: Some(target.source_frame_key.clone()),
                    decode_index: Some(target.decode_index),
                });
            }
            Ok(())
        },
    )?;
    update_media_frame_digests(
        state,
        &version.version_id,
        &resolved.track.track_id,
        &extracted,
    )?;
    let frames: Vec<PreviewFrame> = frames
        .into_iter()
        .map(|frame| {
            frame.ok_or_else(|| db::internal_error("timed preview", "extracted frame missing"))
        })
        .collect::<Result<_, _>>()?;
    let meta = TimedPreviewMeta {
        track_id: resolved.track.track_id.clone(),
        time_base,
        spec: plan.spec.clone(),
        plan: plan.clone(),
        columns,
        mapping_policy: MAPPING_POLICY.to_string(),
        extractor: ProcessorRef {
            id: EXTRACTOR_ID.to_string(),
            version: EXTRACTOR_VERSION.to_string(),
        },
        tools: resolved.tools.tool_refs(),
    };
    let manifest = PreviewManifest {
        preview_id,
        kind,
        asset_id: asset_id.to_string(),
        version_id: version.version_id.clone(),
        sequence: None,
        background,
        width: layout.width,
        height: layout.height,
        processor: ProcessorRef {
            id: TIMED_PREVIEW_PROCESSOR_ID.to_string(),
            version: TIMED_PREVIEW_PROCESSOR_VERSION.to_string(),
        },
        frames,
        timed: Some(meta),
        model: None,
    };
    let bytes = canvas.encode_png()?;
    Ok((manifest, bytes))
}

/// Rebuilds a cached timed preview PNG from its stored manifest. Called by
/// `previews.read` when the derived cache file is missing.
pub fn render_cached_timed_manifest(
    state: &CoreState,
    manifest: &PreviewManifest,
    version: &VersionRow,
) -> Result<Vec<u8>, ApiError> {
    let meta = manifest
        .timed
        .as_ref()
        .ok_or_else(|| db::internal_error("timed preview", "manifest has no timed metadata"))?;
    let asset_id = manifest.asset_id.clone();
    let resolved = resolve_timed_track(state, &asset_id, version, Some(meta.track_id.as_str()))?;
    let layout = processor::PreviewLayout {
        width: manifest.width,
        height: manifest.height,
        frames: manifest
            .frames
            .iter()
            .map(|frame| frame.preview_rect)
            .collect(),
    };
    let mut canvas = LayoutRenderCanvas::new(
        preview_layout_params(),
        manifest.kind,
        manifest.background,
        layout,
        timed_render_frames(manifest),
    )?;
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, frame) in manifest.frames.iter().enumerate() {
        let decode_index = frame
            .decode_index
            .ok_or_else(|| db::internal_error("timed preview manifest", "missing decode_index"))?;
        groups.entry(decode_index).or_default().push(index);
    }
    let decode_indices: Vec<u32> = groups.keys().copied().collect();
    let (blob_path, _) = primary_blob_path(state, version)?;
    let temp_dir = timed_temp_dir(state);
    stream_frames_for_indices(
        &blob_path,
        &resolved.track,
        &resolved.frames,
        &decode_indices,
        &resolved.tools,
        &temp_dir,
        || Ok(()),
        |source| {
            let decode_index = source.frame.decode_index;
            let indices = groups.get(&decode_index).ok_or_else(|| {
                db::internal_error("timed preview manifest", "extracted frame has no target")
            })?;
            let pixels = &source.pixels;
            let render_source = RenderSource {
                role: FileRole::Primary,
                ordinal: 0,
                width: pixels.width,
                height: pixels.height,
                rgba: &pixels.rgba,
            };
            for &index in indices {
                let frame = &manifest.frames[index];
                if frame.pixel_sha256 != source.pixel_sha256 {
                    return Err(db::internal_error(
                        "timed preview manifest",
                        "re-extracted source frame does not match the manifest digest",
                    ));
                }
                if frame.source_rect.width != pixels.width
                    || frame.source_rect.height != pixels.height
                {
                    return Err(db::internal_error(
                        "timed preview manifest",
                        "re-extracted source frame dimensions do not match the manifest",
                    ));
                }
                canvas.draw_frame(index, &render_source)?;
            }
            Ok(())
        },
    )?;
    canvas.encode_png()
}

fn store_timed_preview_index(
    state: &CoreState,
    manifest: &PreviewManifest,
    image_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| db::internal_error("manifest encode", error))?;
    let relative_path = crate::preview::preview_relative_path(&manifest.preview_id);
    let conn = state.db.lock();
    db::map_db(
        "timed preview manifest index upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256, generated_at,
                manifest_json
             ) VALUES (?1, 'preview', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                output_kind = 'preview',
                asset_id = excluded.asset_id,
                version_id = excluded.version_id,
                processor_id = excluded.processor_id,
                processor_version = excluded.processor_version,
                relative_path = excluded.relative_path,
                content_sha256 = excluded.content_sha256,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                manifest.preview_id,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                image_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

pub(crate) fn previews_timed(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let parsed: PreviewsTimedParams = params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"));
        }
        if let Some(version_id) = &parsed.version_id
            && version_id.is_empty()
        {
            return Err(params::invalid_params("version_id must not be empty")
                .with_detail("field", "version_id")
                .with_detail("reason", "invalid_value"));
        }
        let kind = validate_timed_preview_kind(parsed.kind.unwrap_or(PreviewKind::Filmstrip))?;
        let background = parsed.background.unwrap_or(PreviewBackground::Checkerboard);
        let spec = TimedSamplingSpec {
            track_id: parsed.track_id.clone(),
            start_ms: parsed.start_ms,
            end_ms: parsed.end_ms,
            sample_rate_hz: parsed.sample_rate_hz,
            playback_fps: None,
        };
        let _ = compute_timed_targets(&spec)?;
        let (asset, version) = {
            let conn = state.db.lock();
            let Some(asset) = crate::assets::load_asset(&conn, &parsed.asset_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if asset.lifecycle == shiori_api::LifecycleState::Purged {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let version_id = match &parsed.version_id {
                Some(id) => id.clone(),
                None => asset
                    .current_version_id
                    .clone()
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
            };
            let Some(version) = crate::assets::load_version(&conn, &version_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if version.asset_id != asset.asset_id {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            (asset, version)
        };
        let (manifest, bytes) = build_timed_preview_bytes(
            state,
            &asset.asset_id,
            &version,
            &spec,
            kind,
            parsed.columns,
            background,
        )?;
        let image_sha256 = sha256_hex(&bytes);
        crate::preview::write_preview_cache(state.library.root(), &manifest.preview_id, &bytes)?;
        store_timed_preview_index(state, &manifest, &image_sha256, &now_rfc3339())?;
        let inline = if parsed.inline.unwrap_or(false) {
            Some(InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256: image_sha256.clone(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        } else {
            None
        };
        let result = PreviewsTimedResult {
            preview: manifest,
            inline,
        };
        serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
    })();
    let result = result.map_err(|error| {
        if let Some(field) = error
            .details
            .get("field")
            .and_then(Value::as_str)
            .map(str::to_string)
            && let Some(stripped) = field.strip_prefix("timed.")
        {
            error.with_detail("field", stripped.to_string())
        } else {
            error
        }
    });
    (result, false)
}

// ---------------------------------------------------------------------------
// Audio extraction, audition, embedded subtitles and media frame timing
// ---------------------------------------------------------------------------

/// Pre-sorted media frames with display intervals precomputed once. Callers
/// that inspect many frames (timed analysis, search snapshots, similarity
/// references, storyboard sampling) build this index once instead of sorting
/// and rescanning all frames for every lookup.
pub struct TimedFrameIndex<'a> {
    ordered: Vec<&'a StoredMediaFrame>,
    ranges: Vec<(u64, u64)>,
}

fn ticks_to_ms(track: &TimedTrackView, ticks: i64) -> u64 {
    let tb = track.time_base;
    let rel = i128::from(ticks) - i128::from(track.start_pts);
    let ms = rel * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
    ms.max(0).min(i128::from(u64::MAX)) as u64
}

fn frame_range_at(
    track: &TimedTrackView,
    frame: &StoredMediaFrame,
    start_ms: u64,
    next_start_ms: Option<u64>,
) -> (u64, u64) {
    let tb = track.time_base;
    let mut end_ms = match next_start_ms {
        Some(value) if value > start_ms => value,
        _ => match frame.duration_ticks {
            Some(duration) if duration > 0 => {
                let ms =
                    i128::from(duration) * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
                start_ms.saturating_add(ms.max(1).min(i128::from(u64::MAX)) as u64)
            }
            _ => start_ms.saturating_add(1),
        },
    };
    if let Some(duration_ms) = track.duration_ms {
        end_ms = end_ms.min(duration_ms);
    }
    if let Some(next_start) = next_start_ms {
        end_ms = end_ms.max(next_start.min(start_ms.saturating_add(1)));
    }
    if end_ms <= start_ms {
        end_ms = start_ms.saturating_add(1);
    }
    (start_ms, end_ms)
}

/// Computes display intervals for already-sorted frames in one pass.
pub fn media_frame_ranges_sorted(
    track: &TimedTrackView,
    ordered: &[&StoredMediaFrame],
) -> Vec<(u64, u64)> {
    let mut next_starts: Vec<Option<u64>> = vec![None; ordered.len()];
    let mut next_pts_ms: Option<u64> = None;
    let mut index = ordered.len();
    while index > 0 {
        index -= 1;
        let pts = ordered[index].source_pts_ticks;
        let mut group_start = index;
        while group_start > 0 && ordered[group_start - 1].source_pts_ticks == pts {
            group_start -= 1;
        }
        for slot in &mut next_starts[group_start..=index] {
            *slot = next_pts_ms;
        }
        next_pts_ms = Some(ticks_to_ms(track, pts));
        index = group_start;
    }
    ordered
        .iter()
        .enumerate()
        .map(|(position, frame)| {
            let start_ms = ticks_to_ms(track, frame.source_pts_ticks);
            frame_range_at(track, frame, start_ms, next_starts[position])
        })
        .collect()
}

/// Sorts frames by `(source_pts_ticks, decode_index)` once.
pub fn sort_media_frames(frames: &[StoredMediaFrame]) -> Vec<&StoredMediaFrame> {
    let mut ordered: Vec<&StoredMediaFrame> = frames.iter().collect();
    ordered.sort_by_key(|frame| (frame.source_pts_ticks, frame.decode_index));
    ordered
}

impl<'a> TimedFrameIndex<'a> {
    pub fn new(track: &TimedTrackView, frames: &'a [StoredMediaFrame]) -> Self {
        let ordered = sort_media_frames(frames);
        let ranges = media_frame_ranges_sorted(track, &ordered);
        Self { ordered, ranges }
    }

    pub fn ordered(&self) -> &[&'a StoredMediaFrame] {
        &self.ordered
    }

    pub fn ranges(&self) -> &[(u64, u64)] {
        &self.ranges
    }

    /// Returns the display interval of a frame in this index.
    pub fn range_for(&self, frame: &StoredMediaFrame) -> Option<(u64, u64)> {
        let position = self
            .ordered
            .binary_search_by_key(&(frame.source_pts_ticks, frame.decode_index), |candidate| {
                (candidate.source_pts_ticks, candidate.decode_index)
            })
            .ok()?;
        self.ranges.get(position).copied()
    }

    /// Selects the frame displayed at `time_ms` using binary search over the
    /// precomputed display intervals (clamped to the first frame).
    pub fn at_time(&self, time_ms: u64) -> Option<&'a StoredMediaFrame> {
        if self.ordered.is_empty() {
            return None;
        }
        let position = self
            .ranges
            .partition_point(|(start_ms, _)| *start_ms <= time_ms);
        let selected = position.saturating_sub(1);
        Some(self.ordered[selected])
    }

    /// Effective track duration in milliseconds: probe duration when known,
    /// else the end of the last frame's display interval.
    pub fn effective_duration_ms(&self, track: &TimedTrackView) -> Option<u64> {
        track
            .duration_ms
            .or_else(|| self.ranges.last().map(|(_, end_ms)| *end_ms))
    }
}

/// Frame timing in milliseconds: starts at `pts - track.start_pts` and ends at
/// the next frame's presentation time, the frame duration, or the track end.
pub fn media_frame_time_range(
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
    frame: &StoredMediaFrame,
) -> (u64, u64) {
    let index = TimedFrameIndex::new(track, frames);
    index.range_for(frame).unwrap_or_else(|| {
        (
            ticks_to_ms(track, frame.source_pts_ticks),
            ticks_to_ms(track, frame.source_pts_ticks).saturating_add(1),
        )
    })
}

/// Selects the frame displayed at `time_ms` (display intervals, clamped to the
/// first/last frame like the sampling plan).
pub fn media_frame_at_time<'a>(
    track: &TimedTrackView,
    frames: &'a [StoredMediaFrame],
    time_ms: u64,
) -> Option<&'a StoredMediaFrame> {
    TimedFrameIndex::new(track, frames).at_time(time_ms)
}

/// Converts a track-relative millisecond offset into the container input
/// timestamp used by FFmpeg seek (`start_pts * time_base + start_ms`).
pub fn audio_input_start_ms(track: &TimedTrackView, start_ms: u64) -> i64 {
    let tb = track.time_base;
    let offset =
        i128::from(track.start_pts) * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
    let value = offset + i128::from(start_ms);
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Validates the cached PCM WAV structure without trusting its RIFF prefix.
/// Streaming FFmpeg output uses sentinel sizes (`0xFFFFFFFF`) for RIFF/data.
fn validate_audition_wav(bytes: &[u8], sample_rate_hz: u32, channels: u8) -> bool {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return false;
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if riff_size != u32::MAX && riff_size as usize != bytes.len() - 8 {
        return false;
    }
    let block_align = u16::from(channels) * 2;
    let expected_byte_rate = sample_rate_hz.saturating_mul(u32::from(block_align));
    let mut position = 12usize;
    let mut saw_fmt = false;
    let mut saw_data = false;
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]);
        let body = position + 8;
        if id == b"fmt " {
            if size < 16 || body + size as usize > bytes.len() {
                return false;
            }
            let format = u16::from_le_bytes([bytes[body], bytes[body + 1]]);
            let found_channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let found_rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let found_byte_rate = u32::from_le_bytes([
                bytes[body + 8],
                bytes[body + 9],
                bytes[body + 10],
                bytes[body + 11],
            ]);
            let found_align = u16::from_le_bytes([bytes[body + 12], bytes[body + 13]]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            if format != 1
                || found_channels != u16::from(channels)
                || found_rate != sample_rate_hz
                || found_byte_rate != expected_byte_rate
                || found_align != block_align
                || bits != 16
            {
                return false;
            }
            saw_fmt = true;
            position = body + size as usize + (size as usize & 1);
        } else if id == b"data" {
            let available = bytes.len() - body;
            let data_len = if size == u32::MAX {
                available
            } else {
                let declared = size as usize;
                if body + declared != bytes.len() {
                    return false;
                }
                declared
            };
            if data_len == 0 || data_len % block_align as usize != 0 {
                return false;
            }
            saw_data = true;
            break;
        } else {
            if size == u32::MAX {
                return false;
            }
            let next = body + size as usize + (size as usize & 1);
            if next > bytes.len() {
                return false;
            }
            position = next;
        }
    }
    saw_fmt && saw_data
}

/// Extracts a bounded mono/stereo PCM WAV clip from an audio track.
#[allow(clippy::too_many_arguments)]
pub fn extract_audio_wav(
    blob_path: &Path,
    track: &TimedTrackView,
    start_ms: u64,
    end_ms: u64,
    sample_rate_hz: u32,
    channels: u8,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<Vec<u8>, ApiError> {
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    if end_ms <= start_ms {
        return Err(invalid_spec(
            "start_ms",
            "out_of_range",
            "end_ms must be greater than start_ms",
        ));
    }
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let input_start_ms = audio_input_start_ms(track, start_ms);
    let start_secs = format!("{:.6}", input_start_ms as f64 / 1000.0);
    let duration_secs = format!("{:.6}", (end_ms - start_ms) as f64 / 1000.0);
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-ss".into(),
        start_secs.into(),
        "-t".into(),
        duration_secs.into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-vn".into(),
        "-sn".into(),
        "-dn".into(),
        "-ac".into(),
        channels.to_string().into(),
        "-ar".into(),
        sample_rate_hz.to_string().into(),
        "-c:a".into(),
        "pcm_s16le".into(),
        "-f".into(),
        "wav".into(),
        "pipe:1".into(),
    ];
    let max_bytes = 4 * 1024 * 1024 + u64::from(sample_rate_hz) * u64::from(channels) * 2 * 31;
    let output = tools::run_tool_streaming(
        &binary,
        &args,
        temp_dir,
        AUDIO_EXTRACT_TIMEOUT_MS,
        max_bytes,
    )
    .map_err(|failure| {
        if failure.timed_out {
            ApiError::new(ErrorCode::Internal, "audio extraction timed out")
                .with_detail("reason", "audio_extraction_timeout")
        } else if failure.output_too_large {
            ApiError::new(ErrorCode::InvalidRequest, "audio clip exceeds size limit")
                .with_detail("reason", "audio_clip_too_large")
        } else if failure.message.contains("failed to start tool") {
            tool_missing_error("ffmpeg")
        } else {
            ApiError::new(ErrorCode::InvalidRequest, "audio extraction failed")
                .with_detail("reason", "audio_extraction_failed")
                .with_detail("detail", format!("{}: {}", failure.message, failure.stderr))
        }
    })?;
    if output.status != 0 || output.stdout.len() < 44 || &output.stdout[0..4] != b"RIFF" {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "audio extraction failed")
                .with_detail("reason", "audio_extraction_failed")
                .with_detail("detail", output.stderr),
        );
    }
    Ok(output.stdout)
}

/// Extracts one embedded subtitle stream as SRT bytes via ffmpeg.
pub fn extract_embedded_subtitle(
    blob_path: &Path,
    track: &TimedTrackView,
    tools: &MediaTools,
    temp_dir: &Path,
) -> Result<Vec<u8>, ApiError> {
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let binary = tools
        .ffmpeg
        .path
        .as_ref()
        .map(PathBuf::from)
        .ok_or_else(|| tool_missing_error("ffmpeg"))?;
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-i".into(),
        blob_path.as_os_str().to_os_string(),
        "-map".into(),
        format!("0:{}", track.stream_index).into(),
        "-c:s".into(),
        "srt".into(),
        "-f".into(),
        "srt".into(),
        "pipe:1".into(),
    ];
    let output = tools::run_tool_streaming(
        &binary,
        &args,
        temp_dir,
        SUBTITLE_EXTRACT_TIMEOUT_MS,
        MAX_SUBTITLE_BYTES,
    )
    .map_err(|failure| {
        let reason = if failure.timed_out {
            "subtitle_extraction_timeout"
        } else if failure.output_too_large {
            "subtitle_too_large"
        } else if failure.message.contains("failed to start tool") {
            "tool_missing"
        } else {
            "subtitle_extraction_failed"
        };
        ApiError::new(
            ErrorCode::InvalidRequest,
            "embedded subtitle extraction failed",
        )
        .with_detail("reason", reason)
        .with_detail("detail", format!("{}: {}", failure.message, failure.stderr))
    })?;
    if output.status != 0 {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "embedded subtitle extraction failed",
        )
        .with_detail("reason", "subtitle_extraction_failed")
        .with_detail("detail", output.stderr));
    }
    Ok(output.stdout)
}

#[allow(clippy::too_many_arguments)]
fn audition_cache_key(
    asset_id: &str,
    version_id: &str,
    blob_sha256: &str,
    track: &TimedTrackView,
    start_ms: u64,
    end_ms: u64,
    sample_rate_hz: u32,
    channels: u8,
    tools: &MediaTools,
) -> Value {
    json!({
        "cache_kind": "audition",
        "processor": {"id": AUDITION_PROCESSOR_ID, "version": AUDITION_PROCESSOR_VERSION},
        "asset_id": asset_id,
        "version_id": version_id,
        "blob_sha256": blob_sha256,
        "track_id": track.track_id,
        "stream_index": track.stream_index,
        "time_base": {"num": track.time_base.num, "den": track.time_base.den},
        "start_ms": start_ms,
        "end_ms": end_ms,
        "sample_rate_hz": sample_rate_hz,
        "channels": channels,
        "tools": tools.tool_refs(),
    })
}

/// Generates (or reads from the derived cache) a controlled WAV audition clip
/// for a timed-media audio track. Runs all external work outside DB locks.
pub(crate) fn audition(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(
            values,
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
            "content.audition params",
        )?;
        let parsed: ContentAuditionParams = params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"));
        }
        let sample_rate_hz = parsed
            .sample_rate_hz
            .unwrap_or(shiori_api::DEFAULT_AUDITION_SAMPLE_RATE_HZ);
        if !(8_000..=48_000).contains(&sample_rate_hz) {
            return Err(params::invalid_params("sample_rate_hz is out of range")
                .with_detail("field", "sample_rate_hz")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 8000)
                .with_detail("max", 48000));
        }
        let channels = parsed.channels.unwrap_or(1);
        if !(1..=2).contains(&channels) {
            return Err(params::invalid_params("channels must be 1 or 2")
                .with_detail("field", "channels")
                .with_detail("reason", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", 2));
        }
        let (asset, version, version_class) = {
            let conn = state.db.lock();
            let Some(asset) = assets::load_asset(&conn, &parsed.asset_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if asset.lifecycle == shiori_api::LifecycleState::Purged {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let version_id = match &parsed.version_id {
                Some(id) => id.clone(),
                None => asset
                    .current_version_id
                    .clone()
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
            };
            let Some(version) = assets::load_version(&conn, &version_id)? else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if version.asset_id != asset.asset_id {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            }
            let version_class = assets::asset_class_for_version(&conn, &version)?;
            (asset, version, version_class)
        };
        if version_class != AssetClass::TimedMedia {
            return Err(
                ApiError::new(ErrorCode::UnsupportedType, "asset is not timed media")
                    .with_detail("reason", "unsupported_asset_class")
                    .with_detail("asset_class", assets::asset_class_as_str(version_class)),
            );
        }
        let library_root = state.library.root().to_path_buf();
        let tools = tools::probe_media_tools(Some(&library_root));
        if !tools.ffmpeg_available() {
            return Err(
                ApiError::new(ErrorCode::UnsupportedType, "ffmpeg is not available")
                    .with_detail("reason", "tool_missing")
                    .with_detail("tool", "ffmpeg"),
            );
        }
        let tracks = {
            let conn = state.db.lock();
            load_timed_tracks(&conn, &version.version_id)?
        };
        let track = match &parsed.track_id {
            Some(track_id) => tracks
                .iter()
                .find(|track| &track.track_id == track_id)
                .ok_or_else(|| {
                    params::invalid_params("timed track does not exist")
                        .with_detail("field", "track_id")
                        .with_detail("reason", "track_not_found")
                })?,
            None => tracks
                .iter()
                .find(|track| track.kind == TimedTrackKind::Audio)
                .ok_or_else(|| {
                    ApiError::new(ErrorCode::UnsupportedType, "media has no audio track")
                        .with_detail("reason", "no_audio_track")
                })?,
        };
        if track.kind != TimedTrackKind::Audio {
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "timed track is not an audio track",
            )
            .with_detail("reason", "no_audio_track"));
        }
        let track_duration_ms = track.duration_ms.or_else(|| {
            version
                .file_refs
                .iter()
                .find(|file_ref| file_ref.role == FileRole::Primary)
                .map(|_| 0)
        });
        let track_end = track_duration_ms.filter(|value| *value > 0);
        let requested_end = match (parsed.end_ms, parsed.duration_ms) {
            (Some(end), Some(duration)) => {
                if end != parsed.start_ms.saturating_add(duration) {
                    return Err(params::invalid_params("end_ms and duration_ms disagree")
                        .with_detail("field", "duration_ms")
                        .with_detail("reason", "invalid_value"));
                }
                end
            }
            (Some(end), None) => end,
            (None, Some(duration)) => parsed.start_ms.saturating_add(duration),
            (None, None) => {
                let limit =
                    track_end.unwrap_or(parsed.start_ms.saturating_add(MAX_AUDITION_CLIP_MS));
                limit.min(parsed.start_ms.saturating_add(MAX_AUDITION_CLIP_MS))
            }
        };
        if requested_end <= parsed.start_ms {
            return Err(
                params::invalid_params("end_ms must be greater than start_ms")
                    .with_detail("field", "end_ms")
                    .with_detail("reason", "out_of_range"),
            );
        }
        let duration_ms = requested_end - parsed.start_ms;
        if duration_ms > MAX_AUDITION_CLIP_MS {
            return Err(
                params::invalid_params("audition clip exceeds maximum duration")
                    .with_detail("field", "end_ms")
                    .with_detail("reason", "clip_too_long")
                    .with_detail("max_duration_ms", MAX_AUDITION_CLIP_MS),
            );
        }
        if let Some(track_end) = track_end
            && (parsed.start_ms >= track_end || requested_end > track_end)
        {
            return Err(
                params::invalid_params("audition range is outside the audio track")
                    .with_detail("field", "end_ms")
                    .with_detail("reason", "out_of_range")
                    .with_detail("duration_ms", track_end),
            );
        }
        let (blob_path, blob_sha256) = primary_blob_path(state, &version)?;
        if fs::symlink_metadata(&blob_path).is_err() {
            return Err(ApiError::new(ErrorCode::Internal, "source blob is missing"));
        }
        let cache_key_value = audition_cache_key(
            &asset.asset_id,
            &version.version_id,
            &blob_sha256,
            track,
            parsed.start_ms,
            requested_end,
            sample_rate_hz,
            channels,
            &tools,
        );
        let cache_key = sha256_hex(store::canonical_json(&cache_key_value).as_bytes());
        let relative_path = format!("audition/{cache_key}.wav");
        let cache_path = state.library.root().join("derived").join(&relative_path);
        let expected_sha = {
            let conn = state.db.lock();
            let row = conn.query_row(
                "SELECT content_sha256 FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'audition'",
                params![cache_key],
                |row| row.get::<_, String>(0),
            );
            db::map_db("audition derived lookup", row.optional())?
        };
        let valid_cached = fs::read(&cache_path).ok().and_then(|bytes| {
            if !validate_audition_wav(&bytes, sample_rate_hz, channels) {
                return None;
            }
            let sha = sha256_hex(&bytes);
            if let Some(expected) = &expected_sha
                && !expected.is_empty()
                && expected != &sha
            {
                return None;
            }
            Some((bytes, sha))
        });
        let (bytes, sha256, cached) = if let Some((bytes, sha)) = valid_cached {
            (bytes, sha, true)
        } else {
            let temp_dir = timed_temp_dir(state);
            let bytes = extract_audio_wav(
                &blob_path,
                track,
                parsed.start_ms,
                requested_end,
                sample_rate_hz,
                channels,
                &tools,
                &temp_dir,
            )?;
            let sha = sha256_hex(&bytes);
            if let Some(parent) = cache_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            crate::fsutil::write_atomic_private(&cache_path, &bytes)
                .map_err(|error| db::internal_error("audition cache", error))?;
            (bytes, sha, false)
        };
        // Cache hits still repair a missing derived index row (for example
        // after derived_outputs was cleared) so the cache and index agree.
        let now_text = now_rfc3339();
        let manifest = json!({
            "asset_id": asset.asset_id,
            "version_id": version.version_id,
            "track_id": track.track_id,
            "start_ms": parsed.start_ms,
            "end_ms": requested_end,
            "duration_ms": duration_ms,
            "sample_rate_hz": sample_rate_hz,
            "channels": channels,
            "mime": "audio/wav",
            "byte_length": bytes.len(),
            "sha256": sha256,
            "cache_key": cache_key,
            "cached": cached,
            "processor": {"id": AUDITION_PROCESSOR_ID, "version": AUDITION_PROCESSOR_VERSION},
            "tools": tools.tool_refs(),
        });
        {
            let conn = state.db.lock();
            db::map_db(
                "audition derived index upsert",
                conn.execute(
                    "INSERT INTO derived_outputs(
                        cache_key, output_kind, asset_id, version_id, processor_id,
                        processor_version, relative_path, content_sha256, generated_at,
                        manifest_json
                     ) VALUES (?1, 'audition', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(cache_key) DO UPDATE SET
                        output_kind = 'audition',
                        asset_id = excluded.asset_id,
                        version_id = excluded.version_id,
                        processor_id = excluded.processor_id,
                        processor_version = excluded.processor_version,
                        relative_path = excluded.relative_path,
                        content_sha256 = excluded.content_sha256,
                        generated_at = excluded.generated_at,
                        manifest_json = excluded.manifest_json",
                    params![
                        cache_key,
                        asset.asset_id,
                        version.version_id,
                        AUDITION_PROCESSOR_ID,
                        AUDITION_PROCESSOR_VERSION,
                        relative_path,
                        sha256,
                        now_text,
                        manifest.to_string(),
                    ],
                ),
            )?;
        }
        let inline = parsed.inline.unwrap_or(true);
        let result = ContentAuditionResult {
            asset_id: asset.asset_id,
            version_id: version.version_id,
            track_id: track.track_id.clone(),
            format: "wav".to_string(),
            sample_rate_hz,
            channels,
            start_ms: parsed.start_ms,
            end_ms: requested_end,
            duration_ms,
            mime: "audio/wav".to_string(),
            byte_length: bytes.len() as u64,
            sha256,
            cache_key,
            processor: ProcessorRef {
                id: AUDITION_PROCESSOR_ID.to_string(),
                version: AUDITION_PROCESSOR_VERSION.to_string(),
            },
            tools: tools.tool_refs(),
            data_base64: if inline {
                Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
            } else {
                None
            },
        };
        serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

/// Builds the `content.preview` timeline summary for timed_media.
pub(crate) fn content_timeline(
    conn: &Connection,
    version: &VersionRow,
    include_ocr: bool,
) -> Result<ContentTimedTimeline, ApiError> {
    let tracks = load_timed_tracks(conn, &version.version_id)?;
    let duration_ms = tracks.iter().filter_map(|track| track.duration_ms).max();
    let timed_index = crate::media_index::load_media_index_state(conn, &version.version_id)?;
    let units = crate::content::load_units_visible(conn, &version.version_id, None)?;
    let mut counts: BTreeMap<(Option<String>, String), u32> = BTreeMap::new();
    for unit in units {
        let counted = match unit.kind.as_str() {
            "subtitle_cue" | "transcript_segment" => true,
            "ocr_frame" => include_ocr,
            _ => false,
        };
        if counted {
            *counts.entry((unit.track_id, unit.kind)).or_insert(0) += 1;
        }
    }
    let unit_counts = counts
        .into_iter()
        .map(
            |((track_id, kind), count)| shiori_api::ContentTimedUnitCount {
                track_id,
                kind,
                count,
            },
        )
        .collect();
    Ok(ContentTimedTimeline {
        duration_ms,
        tracks,
        preview_via: "previews.timed".to_string(),
        audition_via: "content.audition".to_string(),
        timed_index,
        unit_counts,
    })
}

/// Computes a deterministic map of target frames for callers that already
/// resolved a track and plan.
pub fn map_plan_to_mapped_targets(
    plan: &TimedSamplingPlan,
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
) -> Result<Vec<TimedMappedTarget>, ApiError> {
    map_targets_to_frames(plan, track, frames)
}

/// Tool reference list helper used in manifests and derivation params.
pub fn tool_refs_json(tools: &MediaTools) -> Vec<ExportToolRef> {
    tools
        .tool_refs()
        .into_iter()
        .map(|tool| ExportToolRef {
            id: tool.id,
            version: tool.version,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(time_base: Rational, start_pts: i64) -> TimedTrackView {
        TimedTrackView {
            track_id: "v0".to_string(),
            stream_index: 0,
            kind: TimedTrackKind::Video,
            codec: "h264".to_string(),
            codec_tag: None,
            time_base,
            start_pts,
            duration_pts: None,
            duration_ms: None,
            frame_rate: None,
            width: Some(16),
            height: Some(16),
            sar: None,
            rotation: None,
            display_width: Some(16),
            display_height: Some(16),
            language: None,
            metadata: json!({}),
        }
    }

    fn sample_plan(time_base: Rational, target_time: Rational) -> TimedSamplingPlan {
        TimedSamplingPlan {
            version_id: "version-1".to_string(),
            track_id: "v0".to_string(),
            time_base,
            spec: TimedSamplingSpec {
                track_id: Some("v0".to_string()),
                start_ms: 0,
                end_ms: 1000,
                sample_rate_hz: Rational::new(1, 1),
                playback_fps: None,
            },
            start_ms: 0,
            end_ms: 1000,
            target_count: 1,
            targets: vec![TimedTargetTime {
                index: 0,
                frame_key: "s00".to_string(),
                target_time,
                target_time_ms: target_time.as_f64(),
            }],
            mapping_policy: MAPPING_POLICY.to_string(),
            extractor: ProcessorRef {
                id: EXTRACTOR_ID.to_string(),
                version: EXTRACTOR_VERSION.to_string(),
            },
            tools: Vec::new(),
        }
    }

    fn sample_frame(pts: i64) -> StoredMediaFrame {
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0000".to_string(),
            decode_index: 0,
            source_pts_ticks: pts,
            duration_ticks: None,
            keyframe: true,
            sample_roles: Vec::new(),
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: Some(0),
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        }
    }

    #[test]
    fn normalize_rotation_accepts_only_quarter_turns() {
        assert_eq!(normalize_rotation(0), 0);
        assert_eq!(normalize_rotation(45), 0);
        assert_eq!(normalize_rotation(89), 0);
        assert_eq!(normalize_rotation(90), 90);
        assert_eq!(normalize_rotation(180), 180);
        assert_eq!(normalize_rotation(270), 270);
        assert_eq!(normalize_rotation(315), 0);
        assert_eq!(normalize_rotation(360), 0);
        assert_eq!(normalize_rotation(-90), 270);
        assert_eq!(normalize_rotation(450), 90);
        assert_eq!(output_canvas_size(16, 8, 45), (16, 8));
        assert_eq!(output_canvas_size(16, 8, 90), (8, 16));
    }

    #[test]
    fn parse_tracks_ignores_attached_pic_and_warns_on_non_quarter_rotation() {
        let streams = json!([
            {
                "index": 0,
                "codec_type": "audio",
                "codec_name": "aac",
                "time_base": "1/1000",
                "start_pts": 0
            },
            {
                "index": 1,
                "codec_type": "video",
                "codec_name": "png",
                "time_base": "1/1000",
                "start_pts": 0,
                "width": 16,
                "height": 16,
                "disposition": {"attached_pic": 1}
            }
        ]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].track_id, "a0");
        assert_eq!(tracks[0].kind, TimedTrackKind::Audio);
        assert!(warnings.is_empty());

        let streams = json!([{
            "index": 0,
            "codec_type": "video",
            "codec_name": "h264",
            "time_base": "1/1000",
            "start_pts": 0,
            "width": 16,
            "height": 16,
            "side_data_list": [{"rotation": 45}]
        }]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].rotation, Some(0));
        let warning = warnings
            .iter()
            .find(|warning| warning.code == "unsupported_rotation")
            .expect("rotation warning");
        assert_eq!(warning.details["raw_rotation"], json!(45));
        assert_eq!(warning.details["rotation"], json!(0));

        let streams = json!([{
            "index": 0,
            "codec_type": "video",
            "codec_name": "h264",
            "time_base": "1/1000",
            "start_pts": 0,
            "width": 16,
            "height": 16,
            "side_data_list": [{"rotation": 90}]
        }]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks[0].rotation, Some(90));
        assert!(warnings.is_empty());
    }

    #[test]
    fn map_targets_to_frames_checks_timestamp_arithmetic() {
        let time_base = Rational::new(1, u64::MAX);
        let plan = sample_plan(time_base, Rational::new(u64::MAX, 1));
        let track = sample_track(time_base, 0);
        let error = map_targets_to_frames(&plan, &track, &[sample_frame(0)])
            .expect_err("target numerator overflow");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("out_of_range")
        );

        let time_base = Rational::new(u64::MAX, 1);
        let plan = sample_plan(time_base, Rational::new(1, 1));
        let track = sample_track(time_base, i64::MIN);
        let error = map_targets_to_frames(&plan, &track, &[sample_frame(i64::MAX)])
            .expect_err("frame timestamp multiplication overflow");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_timed_media")
        );
    }

    #[test]
    fn audio_input_start_ms_accounts_for_start_pts_and_time_base() {
        let mut track = sample_track(Rational::new(1, 1000), 1000);
        track.kind = TimedTrackKind::Audio;
        assert_eq!(audio_input_start_ms(&track, 0), 1000);
        assert_eq!(audio_input_start_ms(&track, 750), 1750);
        track.start_pts = -500;
        assert_eq!(audio_input_start_ms(&track, 0), -500);
        assert_eq!(audio_input_start_ms(&track, 750), 250);
        track.time_base = Rational::new(1, 90_000);
        track.start_pts = 45_000;
        assert_eq!(audio_input_start_ms(&track, 250), 750);
    }

    #[test]
    fn frame_index_reuses_sorted_ranges_and_binary_search() {
        let mut track = sample_track(Rational::new(1, 1000), 100);
        track.kind = TimedTrackKind::Video;
        track.duration_ms = None;
        let mut frames = vec![sample_frame(400), sample_frame(100), sample_frame(250)];
        frames[0].frame_key = "f0002".to_string();
        frames[0].decode_index = 2;
        frames[0].duration_ticks = Some(120);
        frames[1].frame_key = "f0000".to_string();
        frames[1].decode_index = 0;
        frames[2].frame_key = "f0001".to_string();
        frames[2].decode_index = 1;
        let index = TimedFrameIndex::new(&track, &frames);
        let ordered_keys: Vec<&str> = index
            .ordered()
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect();
        assert_eq!(ordered_keys, vec!["f0000", "f0001", "f0002"]);
        assert_eq!(index.ranges(), &[(0, 150), (150, 300), (300, 420)]);
        assert_eq!(index.range_for(&frames[2]), Some((150, 300)));
        assert_eq!(
            index.at_time(0).map(|f| f.frame_key.as_str()),
            Some("f0000")
        );
        assert_eq!(
            index.at_time(149).map(|f| f.frame_key.as_str()),
            Some("f0000")
        );
        assert_eq!(
            index.at_time(150).map(|f| f.frame_key.as_str()),
            Some("f0001")
        );
        assert_eq!(
            index.at_time(300).map(|f| f.frame_key.as_str()),
            Some("f0002")
        );
        assert_eq!(
            index.at_time(9999).map(|f| f.frame_key.as_str()),
            Some("f0002")
        );
        assert_eq!(index.effective_duration_ms(&track), Some(420));
        assert_eq!(
            media_frame_at_time(&track, &frames, 200).map(|f| f.frame_key.as_str()),
            Some("f0001")
        );
        assert_eq!(
            media_frame_time_range(&track, &frames, &frames[0]),
            (300, 420)
        );
    }

    #[test]
    fn decode_budget_is_bounded() {
        let frame_1080p = 1920u64 * 1080 * 4;
        ensure_timed_decode_budget(12, frame_1080p).expect("12 frames 1080p fit budget");
        let error = ensure_timed_decode_budget(1024, frame_1080p).expect_err("budget exceeded");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("timed_decode_budget_exceeded")
        );
        assert_eq!(
            error.details.get("max_bytes").and_then(Value::as_u64),
            Some(MAX_TIMED_TASK_DECODED_BYTES)
        );
    }
}
