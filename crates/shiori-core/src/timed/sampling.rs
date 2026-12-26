//! Sampling plan and target mapping (pure arithmetic, no I/O).

use serde_json::Value;
use shiori_api::{
    ApiError, ErrorCode, ProcessorRef, Rational, TimedSamplingPlan, TimedSamplingSpec,
    TimedTargetTime, TimedTrackKind, TimedTrackView,
};

use super::geometry::{
    invalid_media_error, logical_display_dimensions, no_video_frames_error, no_video_track_error,
    output_canvas_size,
};
use super::{
    EXTRACTOR_ID, EXTRACTOR_VERSION, MAPPING_POLICY, MAX_TIMED_TARGETS, StoredMediaFrame,
    TimedMappedTarget,
};
use crate::content::tools::MediaTools;

// ---------------------------------------------------------------------------
// Sampling plan and target mapping (pure)
// ---------------------------------------------------------------------------
pub(super) fn invalid_spec(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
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
