//! Frame geometry: rotation, display dimensions and controlled frame extraction.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rusqlite::params;
use shiori_api::{ApiError, ErrorCode, Rational, TimedTrackView};

use super::{
    ExtractedFrameMeta, ExtractedSourceFrame, FRAME_EXTRACT_TIMEOUT_MS,
    MAX_TIMED_TASK_DECODED_BYTES, StoredMediaFrame, TimedMappedTarget,
};
use crate::content::tools::{self, MediaTools};
use crate::preview::media::{
    DecodedPixels, MAX_SOURCE_BYTES, MAX_SOURCE_DIMENSION, MAX_SOURCE_PIXELS,
};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;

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

pub(super) fn tool_missing_error(tool: &str) -> ApiError {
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
        mime: "image/png".to_string(),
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
        crate::storage::db::map_db(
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
