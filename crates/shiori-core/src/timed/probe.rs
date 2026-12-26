//! ffprobe invocation and parsing of streams and frames.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use shiori_api::{ContentWarning, Rational, TimedTrackKind, TimedTrackView};

use super::geometry::{logical_display_dimensions, normalize_rotation};
use super::sampling::reduce_rational;
use super::{
    FRAME_PROBE_TIMEOUT_MS, MAX_FRAME_PROBE_BYTES, MAX_MEDIA_FRAMES_PER_TRACK,
    MAX_STREAM_PROBE_BYTES, PROBE_TIMEOUT_MS, StoredMediaFrame,
};
use crate::content::tools::{self, MediaTools};
use crate::content::warning_with;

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

pub(super) fn parse_seconds_ms(raw: &str) -> Option<u64> {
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

pub(super) fn parse_tracks(
    streams: &Value,
    warnings: &mut Vec<ContentWarning>,
) -> Vec<TimedTrackView> {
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

pub(super) fn run_probe_frames(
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

pub(super) struct ProbeFailure {
    pub(super) tool_missing: Option<String>,
    pub(super) message: String,
}

impl ProbeFailure {
    fn tool_missing(tool: &str) -> Self {
        Self {
            tool_missing: Some(tool.to_string()),
            message: format!("{tool} is not available"),
        }
    }

    pub(super) fn message(message: impl Into<String>) -> Self {
        Self {
            tool_missing: None,
            message: message.into(),
        }
    }
}

pub(super) fn run_probe_streams(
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

pub(super) fn library_root_from_temp_dir(temp_dir: &Path) -> Option<PathBuf> {
    let parent = temp_dir.parent()?;
    if parent.file_name().and_then(|name| name.to_str()) == Some("tmp") {
        parent.parent().map(Path::to_path_buf)
    } else {
        Some(temp_dir.to_path_buf())
    }
}
