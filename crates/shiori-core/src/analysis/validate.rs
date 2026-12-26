//! Strict validation of provider responses against the task schemas.

use std::collections::HashSet;

use serde_json::{Map, Value};
use shiori_api::{AnalysisUnitError, Rect};

use super::prepare::{OcrFrameContext, TranscriptionContext};
use super::semantic::{MAX_SEMANTIC_SEGMENT_FRAMES, coverage_intervals_for};
use super::{serialize_value, unit_error};

const MAX_EMBEDDING_DIMENSIONS: usize = 8192;

const MAX_OCR_REGIONS: usize = 256;

const MAX_OCR_TEXT_CHARS: usize = 1024;

const MAX_OCR_TOTAL_CHARS: usize = 65536;

const MAX_TRANSCRIPTION_SEGMENTS: usize = 256;

const MAX_TRANSCRIPTION_SEGMENT_CHARS: usize = 4096;

const MAX_TRANSCRIPTION_TOTAL_CHARS: usize = 65_536;

// ---------------------------------------------------------------------------
// Provider request preparation, HTTP transport and response validation
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(super) enum ValidatedOutput {
    Semantic(Value),
    Ocr(Value),
    Transcription(Value),
    Embedding(Vec<f32>),
}

pub(super) fn schema_error(message: impl Into<String>) -> AnalysisUnitError {
    unit_error("provider_invalid_schema", message)
}

fn validate_string_list(
    value: &Value,
    field: &str,
    max_items: usize,
) -> Result<Vec<String>, AnalysisUnitError> {
    let Some(items) = value.as_array() else {
        return Err(schema_error(format!("{field} must be an array")));
    };
    if items.len() > max_items {
        return Err(schema_error(format!("{field} has too many items")));
    }
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(schema_error(format!("{field} items must be strings")));
        };
        if text.is_empty() || text.chars().count() > 128 {
            return Err(schema_error(format!("{field} items have invalid length")));
        }
        result.push(text.to_string());
    }
    Ok(result)
}

pub(super) fn validate_embedding_response(
    value: &Value,
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    let Some(embedding) = object.get("embedding") else {
        return Err(schema_error("missing field `embedding`"));
    };
    let Some(items) = embedding.as_array() else {
        return Err(schema_error("embedding must be an array"));
    };
    if items.is_empty() || items.len() > MAX_EMBEDDING_DIMENSIONS {
        return Err(schema_error("embedding length is out of range"));
    }
    let mut vector = Vec::with_capacity(items.len());
    for item in items {
        let Some(number) = item.as_f64() else {
            return Err(schema_error("embedding values must be numbers"));
        };
        if !number.is_finite() {
            return Err(schema_error("embedding values must be finite"));
        }
        let as_f32 = number as f32;
        if !as_f32.is_finite() {
            return Err(schema_error("embedding values must be finite"));
        }
        vector.push(as_f32);
    }
    Ok(ValidatedOutput::Embedding(vector))
}

fn validate_semantic_frames_seen(
    value: Option<&Value>,
    frame_keys: &[String],
) -> Result<Vec<String>, AnalysisUnitError> {
    if frame_keys.len() > MAX_SEMANTIC_SEGMENT_FRAMES {
        return Err(schema_error("request frame_manifest exceeds 64 frames"));
    }
    let Some(value) = value else {
        return Ok(frame_keys.to_vec());
    };
    let Some(items) = value.as_array() else {
        return Err(schema_error("frames_seen must be an array"));
    };
    if items.is_empty() {
        return Err(schema_error("frames_seen must not be empty"));
    }
    if items.len() > MAX_SEMANTIC_SEGMENT_FRAMES {
        return Err(schema_error("frames_seen has too many items"));
    }
    let allowed: HashSet<&str> = frame_keys.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let Some(key) = item.as_str() else {
            return Err(schema_error("frames_seen items must be strings"));
        };
        if key.is_empty() || key.chars().count() > 128 || key.chars().any(char::is_control) {
            return Err(schema_error("frames_seen items have invalid length"));
        }
        if !allowed.contains(key) {
            return Err(schema_error(
                "frames_seen must be a subset of the request frame_manifest",
            ));
        }
        if !seen.insert(key.to_string()) {
            return Err(schema_error("frames_seen must not contain duplicates"));
        }
        result.push(key.to_string());
    }
    Ok(result)
}

pub(super) fn validate_semantic_response(
    value: &Value,
    frame_keys: &[String],
    target_frame_keys: &[String],
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    let Some(summary) = object.get("summary") else {
        return Err(schema_error("missing field `summary`"));
    };
    let Some(summary_text) = summary.as_str() else {
        return Err(schema_error("summary must be a string"));
    };
    if summary_text.chars().count() > 8192 {
        return Err(schema_error("summary is too long"));
    }
    let description = match object.get("description") {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(schema_error("description must be a string")),
    };
    let tags = match object.get("tags") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "tags", 64)?,
    };
    let applicable_scenes = match object.get("applicable_scenes") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "applicable_scenes", 64)?,
    };
    let avoid_scenes = match object.get("avoid_scenes") {
        None => Vec::new(),
        Some(value) => validate_string_list(value, "avoid_scenes", 64)?,
    };
    let stage_hints = match object.get("stage_hints") {
        None => None,
        Some(Value::Object(hints)) => {
            for key in hints.keys() {
                if !matches!(key.as_str(), "start_frame" | "peak_frame" | "fade_frame") {
                    return Err(schema_error("unknown field in stage_hints"));
                }
            }
            for value in hints.values() {
                let valid = match value {
                    Value::String(text) => !text.is_empty() && text.chars().count() <= 128,
                    Value::Number(number) => number.as_u64().is_some(),
                    _ => false,
                };
                if !valid {
                    return Err(schema_error(
                        "stage_hints values must be frame keys or labels",
                    ));
                }
            }
            Some(Value::Object(hints.clone()))
        }
        Some(_) => return Err(schema_error("stage_hints must be an object")),
    };
    let stages = match object.get("stages") {
        None => None,
        Some(Value::Array(items)) => {
            if items.len() > 64 {
                return Err(schema_error("stages has too many items"));
            }
            for item in items {
                let Some(stage) = item.as_object() else {
                    return Err(schema_error("stages items must be objects"));
                };
                if stage.is_empty() {
                    return Err(schema_error("stages items must not be empty"));
                }
            }
            Some(Value::Array(items.clone()))
        }
        Some(_) => return Err(schema_error("stages must be an array")),
    };
    let confidence = match object.get("confidence") {
        None => None,
        Some(value) => {
            let Some(number) = value.as_f64() else {
                return Err(schema_error("confidence must be a number"));
            };
            if !number.is_finite() || !(0.0..=1.0).contains(&number) {
                return Err(schema_error("confidence must be between 0 and 1"));
            }
            Some(number)
        }
    };
    let frames_seen = validate_semantic_frames_seen(object.get("frames_seen"), frame_keys)?;
    let seen_set: HashSet<String> = frames_seen.iter().cloned().collect();
    let coverage_intervals = coverage_intervals_for(target_frame_keys, &seen_set);
    let coverage_intervals_value = serde_json::to_value(&coverage_intervals)
        .map_err(|error| schema_error(format!("coverage intervals encode failed: {error}")))?;
    let mut result = Map::new();
    result.insert(
        "summary".to_string(),
        Value::String(summary_text.to_string()),
    );
    if let Some(description) = description {
        result.insert("description".to_string(), Value::String(description));
    }
    result.insert(
        "tags".to_string(),
        Value::Array(tags.into_iter().map(Value::String).collect()),
    );
    result.insert(
        "applicable_scenes".to_string(),
        Value::Array(applicable_scenes.into_iter().map(Value::String).collect()),
    );
    result.insert(
        "avoid_scenes".to_string(),
        Value::Array(avoid_scenes.into_iter().map(Value::String).collect()),
    );
    if let Some(stage_hints) = stage_hints {
        result.insert("stage_hints".to_string(), stage_hints);
    }
    if let Some(stages) = stages {
        result.insert("stages".to_string(), stages);
    }
    if let Some(confidence) = confidence {
        result.insert("confidence".to_string(), Value::from(confidence));
    }
    result.insert(
        "frames_seen".to_string(),
        Value::Array(frames_seen.into_iter().map(Value::String).collect()),
    );
    result.insert("coverage_intervals".to_string(), coverage_intervals_value);
    Ok(ValidatedOutput::Semantic(Value::Object(result)))
}

fn validate_ocr_rect(
    value: &Value,
    image_width: u32,
    image_height: u32,
) -> Result<Rect, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("region must be an object"));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "x" | "y" | "width" | "height") {
            return Err(schema_error("unknown field in region"));
        }
    }
    let read_u32 = |field: &str| -> Result<u32, AnalysisUnitError> {
        let Some(value) = object.get(field) else {
            return Err(schema_error(format!("missing field `{field}` in region")));
        };
        let Some(number) = value.as_u64() else {
            return Err(schema_error(format!(
                "region {field} must be a non-negative integer"
            )));
        };
        u32::try_from(number).map_err(|_| schema_error(format!("region {field} is out of range")))
    };
    let x = read_u32("x")?;
    let y = read_u32("y")?;
    let width = read_u32("width")?;
    let height = read_u32("height")?;
    if width == 0 || height == 0 {
        return Err(schema_error("region width and height must be positive"));
    }
    let Some(right) = x.checked_add(width) else {
        return Err(schema_error("region exceeds image bounds"));
    };
    let Some(bottom) = y.checked_add(height) else {
        return Err(schema_error("region exceeds image bounds"));
    };
    if right > image_width || bottom > image_height {
        return Err(schema_error("region exceeds image bounds"));
    }
    Ok(Rect {
        x,
        y,
        width,
        height,
    })
}

fn validate_confidence(value: &Value, field: &str) -> Result<f64, AnalysisUnitError> {
    let Some(number) = value.as_f64() else {
        return Err(schema_error(format!("{field} must be a number")));
    };
    if !number.is_finite() || !(0.0..=1.0).contains(&number) {
        return Err(schema_error(format!("{field} must be between 0 and 1")));
    }
    Ok(number)
}

pub(super) fn validate_ocr_response(
    value: &Value,
    context: &OcrFrameContext,
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "frame_key" | "regions" | "confidence" | "frames_seen"
        ) {
            return Err(schema_error(format!("unknown field `{key}`")));
        }
    }
    if let Some(frame_key) = object.get("frame_key") {
        let Some(text) = frame_key.as_str() else {
            return Err(schema_error("frame_key must be a string"));
        };
        if text != context.frame_key {
            return Err(schema_error("frame_key does not match the unit frame"));
        }
    }
    let Some(regions) = object.get("regions") else {
        return Err(schema_error("missing field `regions`"));
    };
    let Some(items) = regions.as_array() else {
        return Err(schema_error("regions must be an array"));
    };
    if items.len() > MAX_OCR_REGIONS {
        return Err(schema_error("regions has too many items"));
    }
    let mut validated_regions = Vec::with_capacity(items.len());
    let mut total_chars = 0usize;
    for item in items {
        let Some(region_object) = item.as_object() else {
            return Err(schema_error("regions items must be objects"));
        };
        for key in region_object.keys() {
            if !matches!(key.as_str(), "text" | "region" | "confidence") {
                return Err(schema_error(format!(
                    "unknown field `{key}` in regions item"
                )));
            }
        }
        let Some(text) = region_object.get("text") else {
            return Err(schema_error("missing field `text` in regions item"));
        };
        let Some(text) = text.as_str() else {
            return Err(schema_error("region text must be a string"));
        };
        if text.trim().is_empty() {
            return Err(schema_error("region text must not be empty"));
        }
        if text
            .chars()
            .any(|ch| ch != '\n' && ch != '\r' && ch != '\t' && ch.is_control())
        {
            return Err(schema_error("region text contains control characters"));
        }
        let char_count = text.chars().count();
        if char_count > MAX_OCR_TEXT_CHARS {
            return Err(schema_error("region text is too long"));
        }
        total_chars = total_chars.saturating_add(char_count);
        if total_chars > MAX_OCR_TOTAL_CHARS {
            return Err(schema_error("total ocr text is too long"));
        }
        let Some(rect_value) = region_object.get("region") else {
            return Err(schema_error("missing field `region` in regions item"));
        };
        let rect = validate_ocr_rect(rect_value, context.width, context.height)?;
        let confidence = match region_object.get("confidence") {
            None => None,
            Some(value) => Some(validate_confidence(value, "confidence")?),
        };
        let mut stored = Map::new();
        stored.insert("text".to_string(), Value::String(text.to_string()));
        stored.insert(
            "region".to_string(),
            serialize_value(&rect).map_err(|error| schema_error(error.message))?,
        );
        if let Some(confidence) = confidence {
            stored.insert("confidence".to_string(), Value::from(confidence));
        }
        validated_regions.push(Value::Object(stored));
    }
    let frames_seen = match object.get("frames_seen") {
        None => vec![context.frame_key.clone()],
        Some(value) => {
            let keys = validate_string_list(value, "frames_seen", 64)?;
            if keys.is_empty() {
                return Err(schema_error("frames_seen must not be empty"));
            }
            if keys.iter().any(|key| key != &context.frame_key) {
                return Err(schema_error(
                    "frames_seen must contain only the unit frame_key",
                ));
            }
            keys
        }
    };
    let mut result = Map::new();
    result.insert(
        "frame_key".to_string(),
        Value::String(context.frame_key.clone()),
    );
    result.insert("regions".to_string(), Value::Array(validated_regions));
    result.insert(
        "frames_seen".to_string(),
        Value::Array(frames_seen.into_iter().map(Value::String).collect()),
    );
    if let Some(confidence) = object.get("confidence") {
        result.insert(
            "confidence".to_string(),
            Value::from(validate_confidence(confidence, "confidence")?),
        );
    }
    Ok(ValidatedOutput::Ocr(Value::Object(result)))
}

pub(super) fn validate_transcription_response(
    value: &Value,
    context: &TranscriptionContext,
) -> Result<ValidatedOutput, AnalysisUnitError> {
    let Some(object) = value.as_object() else {
        return Err(schema_error("response must be a JSON object"));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "segments" | "language") {
            return Err(schema_error(format!("unknown field `{key}`")));
        }
    }
    let language = match object.get("language") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if text.trim().is_empty()
                || text.chars().count() > 32
                || text.chars().any(char::is_control)
            {
                return Err(schema_error("language has invalid length or characters"));
            }
            Some(text.clone())
        }
        Some(_) => return Err(schema_error("language must be a string")),
    };
    let Some(segments) = object.get("segments") else {
        return Err(schema_error("missing field `segments`"));
    };
    let Some(items) = segments.as_array() else {
        return Err(schema_error("segments must be an array"));
    };
    if items.len() > MAX_TRANSCRIPTION_SEGMENTS {
        return Err(schema_error("segments has too many items"));
    }
    let mut validated_segments = Vec::with_capacity(items.len());
    let mut total_chars = 0usize;
    let mut previous_end = context.start_ms;
    for item in items {
        let Some(segment) = item.as_object() else {
            return Err(schema_error("segments items must be objects"));
        };
        for key in segment.keys() {
            if !matches!(key.as_str(), "start_ms" | "end_ms" | "text") {
                return Err(schema_error(format!(
                    "unknown field `{key}` in segments item"
                )));
            }
        }
        let read_ms = |field: &str| -> Result<u64, AnalysisUnitError> {
            let Some(value) = segment.get(field) else {
                return Err(schema_error(format!(
                    "missing field `{field}` in segments item"
                )));
            };
            let Some(number) = value.as_u64() else {
                return Err(schema_error(format!(
                    "segment {field} must be a non-negative integer"
                )));
            };
            Ok(number)
        };
        let start_ms = read_ms("start_ms")?;
        let end_ms = read_ms("end_ms")?;
        if end_ms <= start_ms {
            return Err(schema_error("segment end_ms must be greater than start_ms"));
        }
        if start_ms < context.start_ms || end_ms > context.end_ms {
            return Err(schema_error(
                "segment times are outside the requested chunk",
            ));
        }
        if start_ms < previous_end {
            return Err(schema_error("segments must be ordered and non-overlapping"));
        }
        previous_end = end_ms;
        let Some(text) = segment.get("text").and_then(Value::as_str) else {
            return Err(schema_error("segment text must be a string"));
        };
        if text.trim().is_empty() {
            return Err(schema_error("segment text must not be empty"));
        }
        if text
            .chars()
            .any(|ch| ch != '\n' && ch != '\r' && ch != '\t' && ch.is_control())
        {
            return Err(schema_error("segment text contains control characters"));
        }
        let char_count = text.chars().count();
        if char_count > MAX_TRANSCRIPTION_SEGMENT_CHARS {
            return Err(schema_error("segment text is too long"));
        }
        total_chars = total_chars.saturating_add(char_count);
        if total_chars > MAX_TRANSCRIPTION_TOTAL_CHARS {
            return Err(schema_error("total transcription text is too long"));
        }
        let mut stored = Map::new();
        stored.insert("start_ms".to_string(), Value::from(start_ms));
        stored.insert("end_ms".to_string(), Value::from(end_ms));
        stored.insert("text".to_string(), Value::String(text.to_string()));
        validated_segments.push(Value::Object(stored));
    }
    let mut result = Map::new();
    result.insert(
        "track_id".to_string(),
        Value::String(context.track_id.clone()),
    );
    result.insert("start_ms".to_string(), Value::from(context.start_ms));
    result.insert("end_ms".to_string(), Value::from(context.end_ms));
    if let Some(language) = language {
        result.insert("language".to_string(), Value::String(language));
    }
    result.insert("segments".to_string(), Value::Array(validated_segments));
    Ok(ValidatedOutput::Transcription(Value::Object(result)))
}
