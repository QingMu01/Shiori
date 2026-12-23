//! `assets.frame_structure.detect`: atlas-description candidates, alpha
//! projection/gap/periodicity detection and the `single` fallback
//! (contract §8.32).

use std::collections::BTreeSet;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, DetectFrameStructureCandidate, DetectFrameStructureParams,
    DetectFrameStructureResult, ErrorCode, FileRole, FrameOrder, FrameSpec,
    FrameStructureCandidateSource, FrameStructureMode, FrameStructureSpec, FrameStructureSummary,
    GridSpec, ImportWarning, Rect, SequenceSpec, Size,
};

use crate::db;
use crate::dispatch::AuthContext;
use crate::frames;
use crate::import::SourceContext;
use crate::media;
use crate::params;
use crate::state::CoreState;
use crate::time::{now_epoch, now_rfc3339};
use crate::upload;

const MAX_ATLAS_JSON_BYTES: u64 = 1024 * 1024;

pub(crate) fn detect(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match detect_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn detect_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    params::check_known_keys(
        values,
        &["root_id", "upload_id", "source"],
        "frame_structure detect params",
    )?;
    let parsed: DetectFrameStructureParams = params::deserialize(values)?;
    if parsed.source.is_empty() {
        return Err(params::invalid_params("source must not be empty")
            .with_detail("field", "source")
            .with_detail("reason", "invalid_value"));
    }
    let (root_id, upload_id) = match (&parsed.root_id, &parsed.upload_id) {
        (Some(root_id), None) => (Some(root_id.clone()), None),
        (None, Some(upload_id)) => (None, Some(upload_id.clone())),
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "root_id and upload_id are mutually exclusive",
            )
            .with_detail("field", "upload_id")
            .with_detail("reason", "conflicting_source"));
        }
        (None, None) => {
            return Err(
                params::invalid_params("exactly one of root_id or upload_id is required")
                    .with_detail("field", "root_id")
                    .with_detail("reason", "missing_field"),
            );
        }
    };
    let now = now_epoch();
    let now_text = now_rfc3339();
    let source_context = {
        let conn = state.db.lock();
        match upload_id {
            Some(upload_id) => {
                let resolved = upload::resolve_for_use(
                    &conn,
                    state.library.root(),
                    &upload_id,
                    auth,
                    now,
                    &now_text,
                )?;
                SourceContext::upload(resolved)
            }
            None => {
                let root_id = root_id.ok_or_else(|| {
                    params::invalid_params("missing root_id").with_detail("field", "root_id")
                })?;
                let root = crate::import_roots::find_root(&conn, &root_id)?
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
                SourceContext::root(root_id, root.path)
            }
        }
    };

    let source_path = source_context.resolve(state, &parsed.source)?;
    source_context.verify_existing_file(&source_path, &parsed.source, FileRole::Primary, 0)?;
    let (source_bytes, source_sha, source_size) = media::read_source_bytes(&source_path)?;
    let source_mime = crate::content::mime_for_path_and_bytes(&parsed.source, &source_bytes);
    if source_mime != "image/png" {
        return detect_non_png(
            state,
            &parsed.source,
            &source_path,
            source_bytes,
            source_sha,
            source_size,
            source_mime,
        );
    }
    let decoded = media::DecodedSource {
        sha256: source_sha,
        size_bytes: source_size,
        pixels: media::decode_png_bytes(&source_bytes)?,
    };
    source_context.check_upload_content(
        &parsed.source,
        &decoded.sha256,
        decoded.size_bytes,
        FileRole::Primary,
        0,
    )?;
    let primary_info = frames::SourceFileInfo {
        role: FileRole::Primary,
        ordinal: 0,
        width: decoded.pixels.width,
        height: decoded.pixels.height,
    };

    let mut candidates = Vec::new();
    if let Some(atlas) = parse_sibling_atlas(state, &source_context, &parsed.source, &primary_info)
    {
        candidates.push(atlas);
    }
    let detected = detect_alpha_candidates(&decoded, &[primary_info]);
    candidates.extend(detected);
    candidates.push(single_candidate(&primary_info));

    let mut final_candidates = Vec::with_capacity(candidates.len());
    let mut detected_index = 0u32;
    for (kind, mut candidate) in candidates {
        match kind {
            CandidateKind::Description => candidate.candidate_id = "description".to_string(),
            CandidateKind::Detected => {
                detected_index += 1;
                candidate.candidate_id = format!("detected-{detected_index}");
            }
            CandidateKind::Single => candidate.candidate_id = "single".to_string(),
        }
        final_candidates.push(candidate);
    }
    let result = DetectFrameStructureResult {
        source: parsed.source,
        source_width: decoded.pixels.width,
        source_height: decoded.pixels.height,
        source_sha256: decoded.sha256,
        candidates: final_candidates,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

fn detect_non_png(
    state: &CoreState,
    source: &str,
    source_path: &std::path::Path,
    source_bytes: Vec<u8>,
    source_sha: String,
    source_size: u64,
    source_mime: String,
) -> Result<Value, ApiError> {
    let source_name = crate::import::basename_or_default(source);
    let relative =
        crate::content::normalize_reference(source).unwrap_or_else(|| source.to_string());
    let facts = crate::content::neutral_facts(source_mime.clone(), source_size, source_sha.clone());
    let primary = crate::content::PackageFile {
        role: FileRole::Primary,
        ordinal: 0,
        relative_path: relative.clone(),
        name: source_name,
        mime: source_mime.clone(),
        bytes: source_bytes,
        sha256: source_sha.clone(),
        size_bytes: source_size,
        technical_facts: facts.clone(),
        pixels: None,
    };
    let descriptor = crate::content::detect_format(&primary, &[]);
    let unsupported = |format_id: &str,
                       asset_class: AssetClass,
                       parse_state: &str,
                       message: &str| {
        ApiError::new(
            ErrorCode::UnsupportedType,
            "frame structure detection is not available for this asset class",
        )
        .with_detail("reason", "unsupported_asset_class")
        .with_detail("asset_class", crate::assets::asset_class_as_str(asset_class))
        .with_detail(
            "capability",
            json!({
                "supported": format_id != "opaque",
                "asset_class": crate::assets::asset_class_as_str(asset_class),
                "format_id": format_id,
                "parse_state": parse_state,
                "preview_via": if asset_class == AssetClass::Opaque || asset_class == AssetClass::Bundle || asset_class == AssetClass::Document || asset_class == AssetClass::Model { json!("content.preview") } else { Value::Null },
                "message": message,
            }),
        )
    };
    if !descriptor.capabilities.frames {
        return Err(unsupported(
            descriptor.format_id,
            descriptor.asset_class,
            if descriptor.format_id == "opaque" {
                "unsupported"
            } else {
                "parsed"
            },
            if descriptor.asset_class == AssetClass::Model {
                "use content.preview/content.inspect or previews.model for model packages"
            } else {
                "use content.preview/content.inspect for document or bundle assets"
            },
        ));
    }
    // Build a sibling file package for descriptor packages (atlas/engine).
    let mut siblings: Vec<crate::content::PackageFile> = Vec::new();
    if let Some(parent) = source_path.parent() {
        let dir_prefix = source
            .rsplit_once('/')
            .map(|(dir, _)| format!("{dir}/"))
            .unwrap_or_default();
        let mut texture_ordinal = 0u32;
        let mut attachment_ordinal = 0u32;
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                if siblings.len() + 1 >= crate::content::MAX_CONTENT_PACKAGE_FILES {
                    break;
                }
                let path = entry.path();
                if path == source_path {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.file_type().is_file() || meta.file_type().is_symlink() {
                    continue;
                }
                let Ok((bytes, sha, size)) = media::read_source_bytes(&path) else {
                    continue;
                };
                let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let rel_path = format!("{dir_prefix}{file_name}");
                let mime = crate::content::mime_for_path_and_bytes(&rel_path, &bytes);
                let pixels = if mime == "image/png" {
                    media::decode_png_bytes(&bytes).ok()
                } else {
                    None
                };
                let (role, ordinal, file_facts) = if let Some(pixels) = &pixels {
                    let ordinal = texture_ordinal;
                    texture_ordinal += 1;
                    (
                        FileRole::Texture,
                        ordinal,
                        pixels.image().technical_facts(sha.clone(), size),
                    )
                } else {
                    let ordinal = attachment_ordinal;
                    attachment_ordinal += 1;
                    (
                        FileRole::Attachment,
                        ordinal,
                        crate::content::neutral_facts(mime.clone(), size, sha.clone()),
                    )
                };
                siblings.push(crate::content::PackageFile {
                    role,
                    ordinal,
                    relative_path: rel_path,
                    name: file_name.to_string(),
                    mime,
                    bytes,
                    sha256: sha,
                    size_bytes: size,
                    technical_facts: file_facts,
                    pixels,
                });
            }
        }
    }
    let descriptor = crate::content::detect_format(&primary, &siblings);
    let temp_dir = state.library.root().join("tmp").join("content");
    match crate::content::parse_package(&primary, &siblings, &temp_dir) {
        Ok(parsed)
            if parsed.frame_map.mode != FrameStructureMode::None
                && !parsed.frame_map.frames.is_empty() =>
        {
            let spec =
                frames::frame_structure_from_normalized(&parsed.frame_map, &parsed.sequences)?;
            let warnings: Vec<ImportWarning> = parsed
                .warnings
                .iter()
                .map(|warning| ImportWarning {
                    code: warning.code.clone(),
                    message: warning.message.clone(),
                    details: warning.details.clone(),
                })
                .collect();
            let candidate = DetectFrameStructureCandidate {
                candidate_id: "description".to_string(),
                source_kind: FrameStructureCandidateSource::AtlasDescription,
                label: format!("{} description", descriptor.display_name),
                confidence: 0.9,
                frame_structure: spec,
                frame_structure_summary: parsed.frame_structure_summary,
                warnings,
            };
            let result = DetectFrameStructureResult {
                source: source.to_string(),
                source_width: 0,
                source_height: 0,
                source_sha256: source_sha,
                candidates: vec![candidate],
            };
            serde_json::to_value(&result)
                .map_err(|error| db::internal_error("result encode", error))
        }
        Ok(_) => Err(unsupported(
            descriptor.format_id,
            descriptor.asset_class,
            "parsed",
            "package has no frame content",
        )),
        Err(error) => {
            let mut details = json!({
                "supported": true,
                "asset_class": crate::assets::asset_class_as_str(descriptor.asset_class),
                "format_id": descriptor.format_id,
                "parse_state": "failed",
                "preview_via": "previews.get",
                "message": "package could not be parsed for frame structure detection",
            });
            if let Some(reason) = error.details.get("reason") {
                details["reason"] = reason.clone();
            }
            if let Some(dependency) = error.details.get("dependency") {
                details["dependency"] = dependency.clone();
            }
            Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "frame structure detection could not parse the descriptor package",
            )
            .with_detail("reason", "format_package_unavailable")
            .with_detail("capability", details))
        }
    }
}

enum CandidateKind {
    Description,
    Detected,
    Single,
}

fn normalize_candidate(
    spec: &FrameStructureSpec,
    primary: &frames::SourceFileInfo,
) -> Result<frames::NormalizedFrameStructure, ApiError> {
    frames::normalize_frame_structure_with_files(spec, std::slice::from_ref(primary))
}

fn single_candidate(
    primary: &frames::SourceFileInfo,
) -> (CandidateKind, DetectFrameStructureCandidate) {
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    };
    (
        CandidateKind::Single,
        DetectFrameStructureCandidate {
            candidate_id: String::new(),
            source_kind: FrameStructureCandidateSource::Single,
            label: "single".to_string(),
            confidence: 0.1,
            frame_structure: spec,
            frame_structure_summary: FrameStructureSummary {
                mode: FrameStructureMode::Single,
                slot_count: 1,
                empty_slot_count: 0,
                cell_width: Some(primary.width),
                cell_height: Some(primary.height),
                playback_frame_count: None,
                fps: None,
                frame_durations_ms: None,
                total_duration_ms: None,
                loop_play: None,
                default_sequence: None,
            },
            warnings: Vec::new(),
        },
    )
}

// ---------------------------------------------------------------------------
// Atlas description
// ---------------------------------------------------------------------------

fn sibling_json_path(source: &str) -> String {
    let (dir, base) = match source.rsplit_once('/') {
        Some((dir, base)) => (Some(dir), base),
        None => (None, source),
    };
    let stem = match base.rfind('.') {
        Some(position) if position > 0 => &base[..position],
        _ => base,
    };
    match dir {
        Some(dir) => format!("{dir}/{stem}.json"),
        None => format!("{stem}.json"),
    }
}

fn parse_sibling_atlas(
    state: &CoreState,
    context: &SourceContext,
    source: &str,
    primary: &frames::SourceFileInfo,
) -> Option<(CandidateKind, DetectFrameStructureCandidate)> {
    let sibling = sibling_json_path(source);
    let path = context.resolve(state, &sibling).ok()?;
    context
        .verify_existing_file(&path, &sibling, FileRole::Other, 0)
        .ok()?;
    let bytes = upload::read_bounded_file(&path, MAX_ATLAS_JSON_BYTES)?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let parsed = parse_atlas_value(&value)?;
    let (spec, timing_warnings) = parsed;
    let normalized = normalize_candidate(&spec, primary).ok()?;
    let mut warnings = timing_warnings;
    warnings.extend(normalized.warnings);
    Some((
        CandidateKind::Description,
        DetectFrameStructureCandidate {
            candidate_id: String::new(),
            source_kind: FrameStructureCandidateSource::AtlasDescription,
            label: "atlas description".to_string(),
            confidence: 0.95,
            frame_structure: spec,
            frame_structure_summary: normalized.summary,
            warnings,
        },
    ))
}

fn timing_assumed_warning() -> ImportWarning {
    ImportWarning::new(
        "timing_assumed",
        "timing defaults to 12 FPS and non-looping; adjust before import",
    )
}

fn parse_u32(value: Option<&Value>) -> Option<u32> {
    value?.as_u64().and_then(|raw| u32::try_from(raw).ok())
}

fn parse_rect_object(value: &Value) -> Option<Rect> {
    let object = value.as_object()?;
    let x = parse_u32(object.get("x"))?;
    let y = parse_u32(object.get("y"))?;
    let width = parse_u32(object.get("w").or_else(|| object.get("width")))?;
    let height = parse_u32(object.get("h").or_else(|| object.get("height")))?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

fn parse_size_object(value: &Value) -> Option<Size> {
    let object = value.as_object()?;
    let width = parse_u32(object.get("w").or_else(|| object.get("width")))?;
    let height = parse_u32(object.get("h").or_else(|| object.get("height")))?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Size { width, height })
}

struct AtlasFrameParsed {
    key: String,
    rect: Rect,
    rotated: Option<bool>,
    trim: Option<Rect>,
    source_size: Option<Size>,
    duration: Option<u32>,
    empty: bool,
}

fn parse_atlas_frame(key: &str, entry: &Value) -> Option<AtlasFrameParsed> {
    let object = entry.as_object()?;
    let rect_value = object.get("frame").unwrap_or(entry);
    let rect = parse_rect_object(rect_value)?;
    let rotated = object
        .get("rotated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let trimmed = object
        .get("trimmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source_size = object
        .get("sourceSize")
        .or_else(|| object.get("source_size"))
        .and_then(parse_size_object);
    let sprite_rect = object
        .get("spriteSourceSize")
        .or_else(|| object.get("sprite_source_size"))
        .and_then(parse_rect_object);
    let (content_width, content_height) = if rotated {
        (rect.height, rect.width)
    } else {
        (rect.width, rect.height)
    };
    let mut trim = sprite_rect;
    if let Some(trim_rect) = trim.as_mut() {
        if rotated
            && trim_rect.width != content_width
            && trim_rect.height != content_height
            && trim_rect.width == rect.width
            && trim_rect.height == rect.height
        {
            std::mem::swap(&mut trim_rect.width, &mut trim_rect.height);
        }
        let untrimmed = source_size.unwrap_or(Size {
            width: content_width,
            height: content_height,
        });
        let redundant = trim_rect.x == 0
            && trim_rect.y == 0
            && trim_rect.width == untrimmed.width
            && trim_rect.height == untrimmed.height;
        if redundant && !trimmed {
            trim = None;
        }
    }
    let duration = object
        .get("duration")
        .and_then(Value::as_u64)
        .and_then(|raw| u32::try_from(raw).ok())
        .filter(|duration| *duration > 0);
    let empty = object
        .get("empty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(AtlasFrameParsed {
        key: key.to_string(),
        rect,
        rotated: rotated.then_some(true),
        trim,
        source_size,
        duration,
        empty,
    })
}

fn frame_key_width(count: usize) -> usize {
    let last = count.saturating_sub(1);
    let mut digits = 1usize;
    let mut value = last;
    while value >= 10 {
        digits += 1;
        value /= 10;
    }
    digits.max(2)
}

fn build_sequence_spec(
    name: String,
    indices: &[usize],
    frames: &[AtlasFrameParsed],
    frame_keys: &[String],
    warnings: &mut Vec<ImportWarning>,
    timing_warned: &mut bool,
) -> Option<SequenceSpec> {
    if indices.is_empty() || name.trim().is_empty() {
        return None;
    }
    let sequence_frames: Vec<String> = indices
        .iter()
        .filter_map(|index| frame_keys.get(*index).cloned())
        .collect();
    if sequence_frames.len() != indices.len() {
        return None;
    }
    let sequence_durations: Option<Vec<u32>> = indices
        .iter()
        .map(|index| frames[*index].duration)
        .collect();
    let (fps, frame_durations_ms) = match sequence_durations {
        Some(values) if !values.is_empty() => (None, Some(values)),
        _ => {
            if !*timing_warned {
                warnings.push(timing_assumed_warning());
                *timing_warned = true;
            }
            (Some(12.0), None)
        }
    };
    Some(SequenceSpec {
        name,
        frames: sequence_frames,
        fps,
        frame_durations_ms,
        loop_play: false,
        pivot: None,
    })
}

fn parse_atlas_value(value: &Value) -> Option<(FrameStructureSpec, Vec<ImportWarning>)> {
    let frames_value = value.get("frames")?;
    let mut entries: Vec<&Value> = Vec::new();
    match frames_value {
        Value::Array(items) => {
            for item in items {
                if !item.is_object() {
                    return None;
                }
                entries.push(item);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                if !item.is_object() {
                    return None;
                }
                entries.push(item);
            }
        }
        _ => return None,
    }
    if entries.is_empty() {
        return None;
    }
    let width = frame_key_width(entries.len());
    let mut frames = Vec::with_capacity(entries.len());
    let mut frame_specs = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let key = format!("f{index:0width$}");
        let parsed = parse_atlas_frame(&key, entry)?;
        frame_specs.push(FrameSpec {
            key: parsed.key.clone(),
            source_file: None,
            source_file_ordinal: None,
            rect: Some(parsed.rect),
            rotated: parsed.rotated,
            trim: parsed.trim,
            source_size: parsed.source_size,
            pivot: None,
            empty: parsed.empty.then_some(true),
        });
        frames.push(parsed);
    }
    let frame_keys: Vec<String> = frames.iter().map(|frame| frame.key.clone()).collect();
    let mut sequences: Vec<SequenceSpec> = Vec::new();
    let mut warnings = Vec::new();
    let mut timing_warned = false;
    if let Some(tags) = value
        .get("meta")
        .and_then(|meta| meta.get("frameTags"))
        .and_then(Value::as_array)
    {
        let mut seen_names = BTreeSet::new();
        for tag in tags {
            let Some(object) = tag.as_object() else {
                continue;
            };
            let Some(name) = object.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name.trim().is_empty() || !seen_names.insert(name.to_string()) {
                continue;
            }
            let Some(from) = parse_u32(object.get("from")) else {
                continue;
            };
            let Some(to) = parse_u32(object.get("to")) else {
                continue;
            };
            if from > to || to as usize >= frames.len() {
                continue;
            }
            let direction = object
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("forward");
            let forward: Vec<usize> = (from as usize..=to as usize).collect();
            let indices = match direction {
                "reverse" => forward.into_iter().rev().collect(),
                "pingpong" => {
                    let mut indices = forward.clone();
                    if forward.len() > 2 {
                        indices.extend(forward[1..forward.len() - 1].iter().rev().copied());
                    }
                    indices
                }
                _ => forward,
            };
            if let Some(sequence) = build_sequence_spec(
                name.to_string(),
                &indices,
                &frames,
                &frame_keys,
                &mut warnings,
                &mut timing_warned,
            ) {
                sequences.push(sequence);
            }
        }
    }
    if sequences.is_empty() {
        let indices: Vec<usize> = (0..frames.len()).collect();
        if let Some(sequence) = build_sequence_spec(
            "default".to_string(),
            &indices,
            &frames,
            &frame_keys,
            &mut warnings,
            &mut timing_warned,
        ) {
            sequences.push(sequence);
        }
    }
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frame_specs),
        sequences: Some(sequences),
    };
    Some((spec, warnings))
}

// ---------------------------------------------------------------------------
// Alpha projection detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct AxisCandidate {
    pitch: u32,
    cell: u32,
    gap: u32,
    score: f64,
    periodic: bool,
    regular_gap: bool,
}

fn pearson_correlation(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() || a.len() < 2 {
        return None;
    }
    let n = a.len() as f64;
    let mean_a = a.iter().sum::<f64>() / n;
    let mean_b = b.iter().sum::<f64>() / n;
    let mut covariance = 0.0;
    let mut variance_a = 0.0;
    let mut variance_b = 0.0;
    for (x, y) in a.iter().zip(b.iter()) {
        let dx = x - mean_a;
        let dy = y - mean_b;
        covariance += dx * dy;
        variance_a += dx * dx;
        variance_b += dy * dy;
    }
    if variance_a <= 1e-9 || variance_b <= 1e-9 {
        return None;
    }
    let correlation = covariance / (variance_a * variance_b).sqrt();
    if correlation.is_finite() {
        Some(correlation)
    } else {
        None
    }
}

fn trailing_gap(counts: &[u32], pitch: usize) -> u32 {
    if pitch == 0 || counts.is_empty() {
        return 0;
    }
    let mut occupied = vec![false; pitch];
    for (position, count) in counts.iter().enumerate() {
        if *count > 0 {
            occupied[position % pitch] = true;
        }
    }
    let mut gap = 0u32;
    for offset in (0..pitch).rev() {
        if occupied[offset] {
            break;
        }
        gap += 1;
    }
    gap.min(pitch.saturating_sub(1) as u32)
}

fn gap_run_candidate(counts: &[u32]) -> Option<AxisCandidate> {
    let n = counts.len();
    if n < 4 {
        return None;
    }
    let mut zero_runs: Vec<(usize, usize)> = Vec::new();
    let mut occupied_runs: Vec<(usize, usize)> = Vec::new();
    let mut index = 0usize;
    while index < n {
        let is_zero = counts[index] == 0;
        let start = index;
        while index < n && (counts[index] == 0) == is_zero {
            index += 1;
        }
        let len = index - start;
        if is_zero {
            if start > 0 && index < n {
                zero_runs.push((start, len));
            }
        } else {
            occupied_runs.push((start, len));
        }
    }
    if zero_runs.is_empty() || occupied_runs.len() < 2 {
        return None;
    }
    // Group zero runs by equal length; the most common length is the gap.
    let mut best_gap = 0usize;
    let mut best_count = 0usize;
    for (_, len) in &zero_runs {
        let count = zero_runs.iter().filter(|(_, other)| other == len).count();
        if count > best_count || (count == best_count && *len > best_gap) {
            best_count = count;
            best_gap = *len;
        }
    }
    if best_gap == 0 || best_gap >= n {
        return None;
    }
    let matching: Vec<(usize, usize)> = zero_runs
        .iter()
        .copied()
        .filter(|(_, len)| *len == best_gap)
        .collect();
    if matching.len() < 2
        && !(zero_runs.len() == 1
            && occupied_runs
                .iter()
                .all(|(_, len)| *len == occupied_runs[0].1))
    {
        return None;
    }
    let pitch = if matching.len() >= 2 {
        let mut diffs = Vec::new();
        for pair in matching.windows(2) {
            let diff = pair[1].0.saturating_sub(pair[0].0);
            if diff == 0 {
                return None;
            }
            diffs.push(diff);
        }
        let first = diffs[0];
        if diffs.iter().all(|diff| diff.abs_diff(first) <= 1) {
            first
        } else {
            return None;
        }
    } else {
        let first_gap_start = matching[0].0;
        let leading_occupied = occupied_runs
            .iter()
            .find(|(start, _)| *start == 0)
            .map(|(_, len)| *len)?;
        if first_gap_start != leading_occupied {
            return None;
        }
        leading_occupied + best_gap
    };
    if pitch < 2 || pitch >= n {
        return None;
    }
    let cell = pitch.checked_sub(best_gap)?;
    if cell == 0 {
        return None;
    }
    let regularity = matching.len() as f64 / zero_runs.len() as f64;
    let regular_gap = if matching.len() >= 2 {
        true
    } else {
        // A single visible gap is only trusted as a regular cell boundary when
        // the surrounding occupied runs agree exactly.
        occupied_runs
            .iter()
            .all(|(_, len)| *len == occupied_runs[0].1)
    };
    Some(AxisCandidate {
        pitch: pitch as u32,
        cell: cell as u32,
        gap: best_gap as u32,
        score: (0.6 + 0.25 * regularity).min(0.9),
        periodic: true,
        regular_gap,
    })
}

fn axis_candidates(counts: &[u32]) -> Vec<AxisCandidate> {
    let n = counts.len();
    if n < 2 {
        return Vec::new();
    }
    let values: Vec<f64> = counts.iter().map(|count| *count as f64).collect();
    let correlations: Vec<Option<f64>> = (0..=n)
        .map(|lag| {
            if lag == 0 || n - lag < 2 {
                return None;
            }
            let overlap = n - lag;
            pearson_correlation(&values[..overlap], &values[lag..lag + overlap])
        })
        .collect();
    let mut lags: Vec<(usize, f64)> = Vec::new();
    for lag in 2..n {
        let Some(correlation) = correlations[lag] else {
            continue;
        };
        if correlation < 0.5 {
            continue;
        }
        let previous = correlations
            .get(lag - 1)
            .copied()
            .flatten()
            .unwrap_or(f64::NEG_INFINITY);
        let next = correlations
            .get(lag + 1)
            .copied()
            .flatten()
            .unwrap_or(f64::NEG_INFINITY);
        if correlation >= previous && correlation >= next {
            lags.push((lag, correlation));
        }
    }
    lags.sort_by_key(|a| a.0);
    let mut fundamentals: Vec<(usize, f64)> = Vec::new();
    for (lag, score) in lags.into_iter() {
        if fundamentals.iter().any(|(base, _)| lag % *base == 0) {
            continue;
        }
        fundamentals.push((lag, score));
    }
    fundamentals.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut candidates: Vec<AxisCandidate> = Vec::new();
    for (lag, score) in fundamentals.into_iter().take(3) {
        let gap = trailing_gap(counts, lag);
        let cell = (lag as u32).saturating_sub(gap);
        if cell == 0 {
            continue;
        }
        candidates.push(AxisCandidate {
            pitch: lag as u32,
            cell,
            gap,
            score,
            periodic: true,
            regular_gap: false,
        });
    }
    if let Some(gap_candidate) = gap_run_candidate(counts) {
        if let Some(existing) = candidates.iter_mut().find(|candidate| {
            candidate.pitch == gap_candidate.pitch && candidate.gap == gap_candidate.gap
        }) {
            existing.score = existing.score.max(gap_candidate.score);
            existing.regular_gap = gap_candidate.regular_gap;
        } else {
            candidates.push(gap_candidate);
        }
    }
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.pitch.cmp(&b.pitch))
    });
    candidates.truncate(4);
    candidates
}

fn axis_gap_phases(counts: &[u32], bbox_start: u32, pitch: u32) -> Vec<u32> {
    let n = counts.len();
    if n < 3 || pitch == 0 {
        return Vec::new();
    }
    let mut midpoints = Vec::new();
    let mut index = 0usize;
    while index < n {
        if counts[index] != 0 {
            index += 1;
            continue;
        }
        let start = index;
        while index < n && counts[index] == 0 {
            index += 1;
        }
        if start > 0 && index < n {
            midpoints.push((start + index) / 2);
        }
    }
    let Some(first) = midpoints.first().copied() else {
        return Vec::new();
    };
    let base = ((bbox_start as usize + first) % pitch as usize) as u32;
    let mut phases = Vec::new();
    for shift in [-1i32, 0, 1] {
        let phase = (base as i32 + shift).rem_euclid(pitch as i32) as u32;
        phases.push(phase);
    }
    phases.sort_unstable();
    phases.dedup();
    phases
}

fn axis_coverage(counts: &[u32], bbox_start: u32, option: &AxisOption, limit: u32) -> bool {
    if option.origin < 0 || option.cell == 0 || option.pitch == 0 {
        return false;
    }
    let origin = option.origin as u64;
    let pitch = option.pitch as u64;
    let cell = option.cell as u64;
    let columns = option.columns as u64;
    if columns == 0 || origin + (columns - 1) * pitch + cell > limit as u64 {
        return false;
    }
    for (offset, count) in counts.iter().enumerate() {
        if *count == 0 {
            continue;
        }
        let coordinate = bbox_start as u64 + offset as u64;
        if coordinate < origin {
            return false;
        }
        let relative = coordinate - origin;
        let slot = relative / pitch;
        if slot >= columns {
            return false;
        }
        if relative - slot * pitch >= cell {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
struct AxisOption {
    origin: i32,
    pitch: u32,
    cell: u32,
    gap: u32,
    columns: u32,
    score: f64,
    regular_gap: bool,
    periodic: bool,
}

fn axis_options(
    candidates: &[AxisCandidate],
    counts: &[u32],
    bbox_start: u32,
    bbox_end: u32,
    limit: u32,
) -> Vec<AxisOption> {
    if candidates.is_empty() {
        let span = bbox_end - bbox_start;
        return vec![AxisOption {
            origin: bbox_start as i32,
            pitch: span,
            cell: span,
            gap: 0,
            columns: 1,
            score: 0.0,
            regular_gap: false,
            periodic: false,
        }];
    }
    let mut options = Vec::new();
    for candidate in candidates {
        let pitch = candidate.pitch;
        let last_occupied = bbox_end.saturating_sub(1);
        if pitch == 0 || last_occupied < bbox_start {
            continue;
        }
        let columns = (last_occupied - bbox_start) / pitch + 1;
        // Tight variant anchored at the content bounding box.
        if candidate.cell > 0 && candidate.cell < pitch {
            let option = AxisOption {
                origin: bbox_start as i32,
                pitch,
                cell: candidate.cell,
                gap: candidate.gap,
                columns,
                score: candidate.score,
                regular_gap: candidate.regular_gap,
                periodic: candidate.periodic,
            };
            if axis_coverage(counts, bbox_start, &option, limit) {
                options.push(option);
            }
        }
        if candidate.regular_gap && candidate.cell > 0 && candidate.cell < pitch {
            continue;
        }
        // Full-pitch variant (cell = period, gap = 0) at bbox origin.
        let bbox_option = AxisOption {
            origin: bbox_start as i32,
            pitch,
            cell: pitch,
            gap: 0,
            columns: (last_occupied - bbox_start) / pitch + 1,
            score: candidate.score,
            regular_gap: false,
            periodic: candidate.periodic,
        };
        if axis_coverage(counts, bbox_start, &bbox_option, limit) {
            options.push(bbox_option);
        }
        // Full-pitch variants aligned to detected transparent-gap boundaries.
        for phase in axis_gap_phases(counts, bbox_start, pitch) {
            let delta = (bbox_start + pitch - phase) % pitch;
            if delta > bbox_start {
                continue;
            }
            let origin = bbox_start - delta;
            let last = bbox_end.saturating_sub(1);
            if last < origin {
                continue;
            }
            let columns = (last - origin) / pitch + 1;
            let phase_option = AxisOption {
                origin: origin as i32,
                pitch,
                cell: pitch,
                gap: 0,
                columns,
                score: candidate.score,
                regular_gap: false,
                periodic: candidate.periodic,
            };
            if axis_coverage(counts, bbox_start, &phase_option, limit) {
                options.push(phase_option);
            }
        }
    }
    if options.is_empty() {
        let span = bbox_end.saturating_sub(bbox_start);
        if span > 0 {
            return vec![AxisOption {
                origin: bbox_start as i32,
                pitch: span,
                cell: span,
                gap: 0,
                columns: 1,
                score: 0.0,
                regular_gap: false,
                periodic: false,
            }];
        }
    }
    options.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.origin.cmp(&b.origin))
            .then_with(|| a.cell.cmp(&b.cell))
    });
    options.dedup_by(|a, b| {
        a.origin == b.origin && a.pitch == b.pitch && a.cell == b.cell && a.gap == b.gap
    });
    options.truncate(20);
    options
}

fn detect_alpha_candidates(
    decoded: &media::DecodedSource,
    primary: &[frames::SourceFileInfo],
) -> Vec<(CandidateKind, DetectFrameStructureCandidate)> {
    let width = decoded.pixels.width as usize;
    let height = decoded.pixels.height as usize;
    let rgba = &decoded.pixels.rgba;
    if decoded.pixels.transparent_pixel_count == 0 || rgba.len() < width * height * 4 {
        return Vec::new();
    }
    let mut col_counts = vec![0u32; width];
    let mut row_counts = vec![0u32; height];
    let mut occupied_pixels = 0u64;
    for y in 0..height {
        for x in 0..width {
            let alpha = rgba[(y * width + x) * 4 + 3];
            if alpha > 0 {
                col_counts[x] += 1;
                row_counts[y] += 1;
                occupied_pixels += 1;
            }
        }
    }
    if occupied_pixels == 0 {
        return Vec::new();
    }
    let Some(x0) = col_counts.iter().position(|count| *count > 0) else {
        return Vec::new();
    };
    let Some(x1) = col_counts
        .iter()
        .rposition(|count| *count > 0)
        .map(|index| index + 1)
    else {
        return Vec::new();
    };
    let Some(y0) = row_counts.iter().position(|count| *count > 0) else {
        return Vec::new();
    };
    let Some(y1) = row_counts
        .iter()
        .rposition(|count| *count > 0)
        .map(|index| index + 1)
    else {
        return Vec::new();
    };
    let x_counts = &col_counts[x0..x1];
    let y_counts = &row_counts[y0..y1];
    let mut x_candidates = axis_candidates(x_counts);
    let mut y_candidates = axis_candidates(y_counts);
    if x_candidates.is_empty() && y_candidates.is_empty() {
        return Vec::new();
    }
    // Square cells are common; when only one axis shows a clean period, offer
    // that pitch on the other axis as a candidate as well.
    if !x_candidates.is_empty() && y_candidates.is_empty() {
        let best = x_candidates[0];
        y_candidates.push(AxisCandidate {
            pitch: best.pitch,
            cell: best.pitch,
            gap: 0,
            score: best.score * 0.9,
            periodic: true,
            regular_gap: false,
        });
    }
    if !y_candidates.is_empty() && x_candidates.is_empty() {
        let best = y_candidates[0];
        x_candidates.push(AxisCandidate {
            pitch: best.pitch,
            cell: best.pitch,
            gap: 0,
            score: best.score * 0.9,
            periodic: true,
            regular_gap: false,
        });
    }
    let x_best_copy = x_candidates.first().copied();
    let y_best_copy = y_candidates.first().copied();
    if let Some(x_best) = x_best_copy
        && decoded.pixels.height.is_multiple_of(x_best.pitch)
        && !y_candidates
            .iter()
            .any(|candidate| candidate.pitch == x_best.pitch)
    {
        y_candidates.push(AxisCandidate {
            pitch: x_best.pitch,
            cell: x_best.pitch,
            gap: 0,
            score: x_best.score * 0.7,
            periodic: true,
            regular_gap: false,
        });
    }
    if let Some(y_best) = y_best_copy
        && decoded.pixels.width.is_multiple_of(y_best.pitch)
        && !x_candidates
            .iter()
            .any(|candidate| candidate.pitch == y_best.pitch)
    {
        x_candidates.push(AxisCandidate {
            pitch: y_best.pitch,
            cell: y_best.pitch,
            gap: 0,
            score: y_best.score * 0.7,
            periodic: true,
            regular_gap: false,
        });
    }
    let x_options = axis_options(
        &x_candidates,
        x_counts,
        x0 as u32,
        x1 as u32,
        decoded.pixels.width,
    );
    let y_options = axis_options(
        &y_candidates,
        y_counts,
        y0 as u32,
        y1 as u32,
        decoded.pixels.height,
    );
    let any_regular_gap = x_options.iter().any(|option| option.regular_gap)
        || y_options.iter().any(|option| option.regular_gap);
    let mut grids: Vec<(f64, GridSpec, Vec<String>, Vec<String>)> = Vec::new();
    for x_option in &x_options {
        for y_option in &y_options {
            if !x_option.periodic && !y_option.periodic {
                continue;
            }
            let x0_coord = x_option.origin as u64;
            let y0_coord = y_option.origin as u64;
            let cell_w = x_option.cell as u64;
            let cell_h = y_option.cell as u64;
            let gap_x = x_option.gap as u64;
            let gap_y = y_option.gap as u64;
            let columns = x_option.columns;
            let rows = y_option.columns;
            if columns == 0 || rows == 0 {
                continue;
            }
            if (columns as u64).saturating_mul(rows as u64) > 1_048_576 {
                continue;
            }
            let last_x = x0_coord + (columns as u64 - 1) * (cell_w + gap_x) + cell_w;
            let last_y = y0_coord + (rows as u64 - 1) * (cell_h + gap_y) + cell_h;
            if last_x > decoded.pixels.width as u64 || last_y > decoded.pixels.height as u64 {
                continue;
            }
            let grid = GridSpec {
                columns,
                rows,
                origin: [x0_coord as i32, y0_coord as i32],
                cell: [x_option.cell, y_option.cell],
                gap: [x_option.gap, y_option.gap],
                order: FrameOrder::RowMajor,
            };
            let key_width = frame_key_width((columns * rows) as usize);
            let mut empty_keys = Vec::new();
            let mut sequence_frames = Vec::new();
            for index in 0..(columns * rows) {
                let column = (index % columns) as u64;
                let row = (index / columns) as u64;
                let rect_x = x0_coord + column * (cell_w + gap_x);
                let rect_y = y0_coord + row * (cell_h + gap_y);
                let empty = cell_is_empty(
                    rgba,
                    width,
                    rect_x as usize,
                    rect_y as usize,
                    cell_w as usize,
                    cell_h as usize,
                );
                let key = format!("f{index:0key_width$}");
                if empty {
                    empty_keys.push(key);
                } else {
                    sequence_frames.push(key);
                }
            }
            if sequence_frames.is_empty() {
                continue;
            }
            let combined_score = match (x_option.periodic, y_option.periodic) {
                (true, true) => (x_option.score + y_option.score) / 2.0,
                (true, false) => x_option.score * 0.85,
                (false, true) => y_option.score * 0.85,
                (false, false) => 0.0,
            };
            let mut quality = combined_score;
            if cell_w == cell_h {
                quality += 0.12;
            }
            if x_option.regular_gap {
                quality += 0.03;
            }
            if y_option.regular_gap {
                quality += 0.03;
            }
            let full_image_coverage = x0_coord == 0
                && y0_coord == 0
                && last_x == decoded.pixels.width as u64
                && last_y == decoded.pixels.height as u64;
            if full_image_coverage && !any_regular_gap {
                quality += 0.12;
            }
            let confidence = (0.45 + 0.48 * quality.clamp(0.0, 1.0)).clamp(0.15, 0.94);
            grids.push((confidence, grid, empty_keys, sequence_frames));
        }
    }
    // Deduplicate by grid geometry, keeping the highest confidence.
    let mut deduped: Vec<(f64, GridSpec, Vec<String>, Vec<String>)> = Vec::new();
    for candidate in grids {
        let (confidence, grid, empty_keys, frames) = candidate;
        let is_duplicate = deduped.iter().any(|(_, existing, _, _)| {
            existing.columns == grid.columns
                && existing.rows == grid.rows
                && existing.origin == grid.origin
                && existing.cell == grid.cell
                && existing.gap == grid.gap
        });
        if !is_duplicate {
            deduped.push((confidence, grid, empty_keys, frames));
        }
    }
    deduped.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.columns.cmp(&b.1.columns))
            .then_with(|| a.1.rows.cmp(&b.1.rows))
            .then_with(|| a.1.origin.cmp(&b.1.origin))
            .then_with(|| a.1.cell.cmp(&b.1.cell))
    });
    let mut candidates = Vec::new();
    for (confidence, grid, empty_keys, sequence_frames) in deduped.into_iter().take(5) {
        let spec = FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(grid.clone()),
            empty_keys: if empty_keys.is_empty() {
                None
            } else {
                Some(empty_keys)
            },
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: sequence_frames,
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        };
        let Ok(normalized) = normalize_candidate(&spec, &primary[0]) else {
            continue;
        };
        candidates.push((
            CandidateKind::Detected,
            DetectFrameStructureCandidate {
                candidate_id: String::new(),
                source_kind: FrameStructureCandidateSource::Detected,
                label: format!("alpha projection {}x{}", grid.columns, grid.rows),
                confidence,
                frame_structure: spec,
                frame_structure_summary: normalized.summary,
                warnings: vec![timing_assumed_warning()],
            },
        ));
    }
    candidates
}

fn cell_is_empty(
    rgba: &[u8],
    width: usize,
    x: usize,
    y: usize,
    cell_w: usize,
    cell_h: usize,
) -> bool {
    for row in y..y + cell_h {
        for column in x..x + cell_w {
            if rgba[(row * width + column) * 4 + 3] > 0 {
                return false;
            }
        }
    }
    true
}
