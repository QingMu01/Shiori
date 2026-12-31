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

use crate::import::SourceContext;
use crate::preview::processor::{
    LayoutParams, PREVIEW_MULTI_MAX_DIMENSION, PREVIEW_MULTI_MAX_PIXELS,
    PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS,
};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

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
    crate::process::params::check_known_keys(
        values,
        &["root_id", "upload_id", "source"],
        "frame_structure detect params",
    )?;
    let parsed: DetectFrameStructureParams = crate::process::params::deserialize(values)?;
    if parsed.source.is_empty() {
        return Err(
            crate::process::params::invalid_params("source must not be empty")
                .with_detail("field", "source")
                .with_detail("reason", "invalid_value"),
        );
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
            return Err(crate::process::params::invalid_params(
                "exactly one of root_id or upload_id is required",
            )
            .with_detail("field", "root_id")
            .with_detail("reason", "missing_field"));
        }
    };
    let now = now_epoch();
    let now_text = now_rfc3339();
    let source_context = {
        let conn = state.db.lock();
        match upload_id {
            Some(upload_id) => {
                let resolved = crate::import::upload::resolve_for_use(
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
                    crate::process::params::invalid_params("missing root_id")
                        .with_detail("field", "root_id")
                })?;
                let root = crate::import::roots::find_root(&conn, &root_id)?
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
                SourceContext::root(root_id, root.path)
            }
        }
    };

    let source_path = source_context.resolve(state, &parsed.source)?;
    source_context.verify_existing_file(&source_path, &parsed.source, FileRole::Primary, 0)?;
    let (source_bytes, source_sha, source_size) =
        crate::preview::media::read_source_bytes(&source_path)?;
    let source_mime = crate::content::mime_for_path_and_bytes(&parsed.source, &source_bytes);
    if !crate::content::is_still_image_mime(&source_mime) {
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
    let decoded = crate::preview::media::DecodedSource {
        sha256: source_sha.clone(),
        size_bytes: source_size,
        pixels: crate::preview::media::decode_still_image_bytes_cached(
            &source_sha,
            &source_mime,
            &source_bytes,
        )?,
    };
    source_context.check_upload_content(
        &parsed.source,
        &decoded.sha256,
        decoded.size_bytes,
        FileRole::Primary,
        0,
    )?;
    let primary_info = crate::assets::frames::SourceFileInfo {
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
    let detected = detect_regular_grid_candidates(&decoded, &[primary_info]);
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
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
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
                let Ok((bytes, sha, size)) = crate::preview::media::read_source_bytes(&path) else {
                    continue;
                };
                let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let rel_path = format!("{dir_prefix}{file_name}");
                let mime = crate::content::mime_for_path_and_bytes(&rel_path, &bytes);
                let pixels = if crate::content::is_still_image_mime(&mime) {
                    crate::preview::media::decode_still_image_bytes(&mime, &bytes).ok()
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
            let spec = crate::assets::frames::frame_structure_from_normalized(
                &parsed.frame_map,
                &parsed.sequences,
            )?;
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
                .map_err(|error| crate::storage::db::internal_error("result encode", error))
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
    primary: &crate::assets::frames::SourceFileInfo,
) -> Result<crate::assets::frames::NormalizedFrameStructure, ApiError> {
    crate::assets::frames::normalize_frame_structure_with_files(spec, std::slice::from_ref(primary))
}

fn single_candidate(
    primary: &crate::assets::frames::SourceFileInfo,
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
    primary: &crate::assets::frames::SourceFileInfo,
) -> Option<(CandidateKind, DetectFrameStructureCandidate)> {
    let sibling = sibling_json_path(source);
    let path = context.resolve(state, &sibling).ok()?;
    context
        .verify_existing_file(&path, &sibling, FileRole::Other, 0)
        .ok()?;
    let bytes = crate::import::upload::read_bounded_file(&path, MAX_ATLAS_JSON_BYTES)?;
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
// Regular-grid detection
// ---------------------------------------------------------------------------

const DETECT_SMALL_MAX_DIM: usize = 384;
const DETECT_CELL_SIZE: usize = 12;
const DETECT_CELL_PIXELS: usize = DETECT_CELL_SIZE * DETECT_CELL_SIZE;
const DETECT_MIN_CELL_PX: u32 = 16;
const DETECT_MAX_DIVISIONS: u32 = 64;
const DETECT_MAX_SLOTS: u64 = 4096;
const DETECT_MAX_CANDIDATES: usize = 5;
const DETECT_ACTIVE_MIN: f64 = 0.70;
const DETECT_COHERENCE_MIN: f64 = 0.25;
const DETECT_FALLBACK_COHERENCE_MIN: f64 = 0.50;
const DETECT_FALLBACK_IMPROVEMENT: f64 = 0.15;
const SEAM_ENERGY_LIMIT: f64 = 0.08;
const SEAM_VALLEY_ENERGY_LIMIT: f64 = 0.32;
const SEAM_JUMP_LIMIT: f64 = 8.0;

fn preview_layout_fits(
    frame_count: u64,
    columns: u64,
    cell_w: u64,
    cell_h: u64,
    layout: LayoutParams,
) -> bool {
    if frame_count == 0 || columns == 0 || cell_w == 0 || cell_h == 0 {
        return false;
    }
    let (max_dimension, max_pixels) = if frame_count > 1 {
        (PREVIEW_MULTI_MAX_DIMENSION as u64, PREVIEW_MULTI_MAX_PIXELS)
    } else {
        (
            PREVIEW_SINGLE_MAX_DIMENSION as u64,
            PREVIEW_SINGLE_MAX_PIXELS,
        )
    };
    let rows = frame_count.div_ceil(columns);
    let margin = layout.margin as u64;
    let gap = layout.gap as u64;
    let label = layout.label_height as u64;
    let width = 2 * margin + columns * cell_w + (columns - 1) * gap;
    let height = 2 * margin + rows * (label + cell_h) + (rows - 1) * gap;
    width <= max_dimension && height <= max_dimension && width.saturating_mul(height) <= max_pixels
}

/// A candidate is usable as long as a slot-overlay layout fits for some
/// preview column count (1..=16 or the grid's own columns); filmstrip growth
/// is handled at preview build.
fn preview_layout_fits_any_columns(
    frame_count: u64,
    cell_w: u64,
    cell_h: u64,
    layout: LayoutParams,
    own_columns: u64,
) -> bool {
    own_columns > 0
        && own_columns <= 16
        && preview_layout_fits(frame_count, own_columns, cell_w, cell_h, layout)
        || (1..=16).any(|columns| preview_layout_fits(frame_count, columns, cell_w, cell_h, layout))
        || (own_columns > 16
            && preview_layout_fits(frame_count, own_columns, cell_w, cell_h, layout))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForegroundSource {
    Alpha,
    Luminance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Y,
}

struct ForegroundMap {
    source: ForegroundSource,
    col: Vec<f64>,
    row: Vec<f64>,
    small: Vec<f32>,
    small_width: usize,
    small_height: usize,
    integral: Vec<f64>,
    interior_x: f64,
    interior_y: f64,
    width: usize,
    height: usize,
    words_per_row: usize,
    bitmap: Vec<u64>,
}

impl ForegroundMap {
    fn from_decoded(decoded: &crate::preview::media::DecodedSource) -> Option<Self> {
        let width = decoded.pixels.width as usize;
        let height = decoded.pixels.height as usize;
        let rgba = &decoded.pixels.rgba;
        if width == 0 || height == 0 || rgba.len() < width.saturating_mul(height).saturating_mul(4)
        {
            return None;
        }
        let total_pixels = width as u64 * height as u64;
        let source = if decoded.pixels.transparent_pixel_count * 20 >= total_pixels {
            ForegroundSource::Alpha
        } else {
            ForegroundSource::Luminance
        };
        let background = if source == ForegroundSource::Luminance {
            corner_background(rgba, width, height)
        } else {
            [0.0; 3]
        };
        let scale = (DETECT_SMALL_MAX_DIM as f64 / width.max(height) as f64).min(1.0);
        let small_width = ((width as f64 * scale).round() as usize).max(1);
        let small_height = ((height as f64 * scale).round() as usize).max(1);
        let x_map: Vec<usize> = (0..width).map(|x| x * small_width / width).collect();
        let y_map: Vec<usize> = (0..height).map(|y| y * small_height / height).collect();
        let mut x_counts = vec![0u32; small_width];
        for sx in &x_map {
            x_counts[*sx] += 1;
        }
        let mut y_counts = vec![0u32; small_height];
        for sy in &y_map {
            y_counts[*sy] += 1;
        }
        let mut col = vec![0.0f64; width];
        let mut row = vec![0.0f64; height];
        let mut small_sum = vec![0.0f64; small_width * small_height];
        let words_per_row = width.div_ceil(64).max(1);
        let mut bitmap = vec![0u64; height * words_per_row];
        let mut offset = 0usize;
        for (y, sy) in y_map.iter().enumerate() {
            let small_row = *sy * small_width;
            let mut row_sum = 0.0;
            for x in 0..width {
                let pixel = &rgba[offset..offset + 4];
                let fg = match source {
                    ForegroundSource::Alpha => pixel[3] as f64 / 255.0,
                    ForegroundSource::Luminance => {
                        let red = (pixel[0] as f64 - background[0]).abs();
                        let green = (pixel[1] as f64 - background[1]).abs();
                        let blue = (pixel[2] as f64 - background[2]).abs();
                        red.max(green).max(blue) / 255.0
                    }
                };
                col[x] += fg;
                row_sum += fg;
                small_sum[small_row + x_map[x]] += fg;
                if fg > 0.0 {
                    bitmap[y * words_per_row + x / 64] |= 1u64 << (x % 64);
                }
                offset += 4;
            }
            row[y] = row_sum;
        }
        if col.iter().sum::<f64>() <= 0.0 {
            return None;
        }
        let mut small = vec![0.0f32; small_width * small_height];
        for sy in 0..small_height {
            for sx in 0..small_width {
                let count = (x_counts[sx] as u64 * y_counts[sy] as u64).max(1) as f64;
                small[sy * small_width + sx] = (small_sum[sy * small_width + sx] / count) as f32;
            }
        }
        let integral = build_integral(&small, small_width, small_height);
        let interior_x = interior_difference(&small, small_width, small_height, Axis::X);
        let interior_y = interior_difference(&small, small_width, small_height, Axis::Y);
        Some(Self {
            source,
            col,
            row,
            small,
            small_width,
            small_height,
            integral,
            interior_x,
            interior_y,
            width,
            height,
            words_per_row,
            bitmap,
        })
    }

    fn cell_has_fg(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
        any_foreground_in_rect(
            &self.bitmap,
            self.words_per_row,
            self.width,
            self.height,
            x0,
            y0,
            x1,
            y1,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn any_foreground_in_rect(
    bitmap: &[u64],
    words_per_row: usize,
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    let x0 = x0.min(width);
    let x1 = x1.min(width);
    let y0 = y0.min(height);
    let y1 = y1.min(height);
    if x1 <= x0 || y1 <= y0 {
        return false;
    }
    let first_word = x0 / 64;
    let last_word = (x1 - 1) / 64;
    let first_mask = !0u64 << (x0 % 64);
    let last_bits = (x1 - 1) % 64 + 1;
    let last_mask = if last_bits == 64 {
        !0u64
    } else {
        (1u64 << last_bits) - 1
    };
    for y in y0..y1 {
        let row = &bitmap[y * words_per_row..(y + 1) * words_per_row];
        if first_word == last_word {
            if row[first_word] & first_mask & last_mask != 0 {
                return true;
            }
        } else {
            if row[first_word] & first_mask != 0 {
                return true;
            }
            if row[last_word] & last_mask != 0 {
                return true;
            }
            if row[first_word + 1..last_word].iter().any(|word| *word != 0) {
                return true;
            }
        }
    }
    false
}

fn corner_background(rgba: &[u8], width: usize, height: usize) -> [f64; 3] {
    let patch = (width.min(height) / 64).max(1);
    let origins = [
        (0, 0),
        (width - patch, 0),
        (0, height - patch),
        (width - patch, height - patch),
    ];
    let mut channels = [Vec::new(), Vec::new(), Vec::new()];
    let sample_count = 4 * patch * patch;
    for values in &mut channels {
        values.reserve(sample_count);
    }
    for (x0, y0) in origins {
        for y in y0..y0 + patch {
            for x in x0..x0 + patch {
                let index = (y * width + x) * 4;
                channels[0].push(rgba[index]);
                channels[1].push(rgba[index + 1]);
                channels[2].push(rgba[index + 2]);
            }
        }
    }
    let mut background = [0.0; 3];
    for (channel, values) in channels.iter_mut().enumerate() {
        values.sort_unstable();
        let middle = values.len() / 2;
        background[channel] = if values.len().is_multiple_of(2) {
            (values[middle - 1] as f64 + values[middle] as f64) / 2.0
        } else {
            values[middle] as f64
        };
    }
    background
}

fn build_integral(small: &[f32], width: usize, height: usize) -> Vec<f64> {
    let stride = width + 1;
    let mut integral = vec![0.0f64; (height + 1) * stride];
    for y in 0..height {
        let mut row_sum = 0.0;
        for x in 0..width {
            row_sum += small[y * width + x] as f64;
            integral[(y + 1) * stride + x + 1] = integral[y * stride + x + 1] + row_sum;
        }
    }
    integral
}

fn interior_difference(small: &[f32], width: usize, height: usize, axis: Axis) -> f64 {
    match axis {
        Axis::X => {
            if width <= 1 {
                return 0.0;
            }
            let mut total = 0.0;
            for y in 0..height {
                let base = y * width;
                for x in 1..width {
                    total += (small[base + x] as f64 - small[base + x - 1] as f64).abs();
                }
            }
            total / (width - 1) as f64 / height as f64
        }
        Axis::Y => {
            if height <= 1 {
                return 0.0;
            }
            let mut total = 0.0;
            for y in 1..height {
                for x in 0..width {
                    total +=
                        (small[y * width + x] as f64 - small[(y - 1) * width + x] as f64).abs();
                }
            }
            total / (height - 1) as f64 / width as f64
        }
    }
}

fn boundary_jump(foreground: &ForegroundMap, axis: Axis, fraction: f64) -> f64 {
    let width = foreground.small_width;
    let height = foreground.small_height;
    let small = &foreground.small;
    match axis {
        Axis::X => {
            let boundary = (fraction * width as f64).round() as usize;
            if boundary == 0 || boundary >= width {
                return 0.0;
            }
            let left_start = boundary.saturating_sub(2);
            let right_end = (boundary + 2).min(width);
            let mut total = 0.0;
            for y in 0..height {
                let base = y * width;
                let left = small[base + left_start..base + boundary]
                    .iter()
                    .map(|value| *value as f64)
                    .sum::<f64>()
                    / (boundary - left_start) as f64;
                let right = small[base + boundary..base + right_end]
                    .iter()
                    .map(|value| *value as f64)
                    .sum::<f64>()
                    / (right_end - boundary) as f64;
                total += (left - right).abs();
            }
            total / height as f64
        }
        Axis::Y => {
            let boundary = (fraction * height as f64).round() as usize;
            if boundary == 0 || boundary >= height {
                return 0.0;
            }
            let top_start = boundary.saturating_sub(2);
            let bottom_end = (boundary + 2).min(height);
            let mut total = 0.0;
            for x in 0..width {
                let mut top = 0.0;
                for y in top_start..boundary {
                    top += small[y * width + x] as f64;
                }
                let mut bottom = 0.0;
                for y in boundary..bottom_end {
                    bottom += small[y * width + x] as f64;
                }
                let top = top / (boundary - top_start) as f64;
                let bottom = bottom / (bottom_end - boundary) as f64;
                total += (top - bottom).abs();
            }
            total / width as f64
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AxisCheck {
    all_good: bool,
    quality: f64,
}

fn axis_check(foreground: &ForegroundMap, axis: Axis, count: u32) -> AxisCheck {
    if count <= 1 {
        return AxisCheck {
            all_good: true,
            quality: 1.0,
        };
    }
    let (length, projection, interior) = match axis {
        Axis::X => (foreground.col.len(), &foreground.col, foreground.interior_x),
        Axis::Y => (foreground.row.len(), &foreground.row, foreground.interior_y),
    };
    let count = count as usize;
    let cell_length = length / count;
    if cell_length == 0 {
        return AxisCheck {
            all_good: false,
            quality: 0.0,
        };
    }
    let mean = projection.iter().sum::<f64>() / length as f64;
    if mean <= 0.0 {
        return AxisCheck {
            all_good: false,
            quality: 0.0,
        };
    }
    let mut prefix = Vec::with_capacity(length + 1);
    prefix.push(0.0);
    let mut sum = 0.0;
    for value in projection {
        sum += *value;
        prefix.push(sum);
    }
    let mut good_count = 0usize;
    for index in 1..count {
        let boundary = index * cell_length;
        let edge = projection[boundary - 1].min(projection[boundary]);
        let start = boundary.saturating_sub(cell_length);
        let end = (boundary + cell_length).min(length);
        let left_end = boundary.saturating_sub(2).max(start);
        let right_start = (boundary + 2).min(end);
        let local_sum = (prefix[left_end] - prefix[start]) + (prefix[end] - prefix[right_start]);
        let local_count = (left_end - start) + (end - right_start);
        let local_mean = if local_count > 0 {
            local_sum / local_count as f64
        } else {
            mean
        };
        let energy_ratio = if local_mean > 1e-9 {
            edge / local_mean
        } else {
            edge / mean
        };
        let jump = boundary_jump(foreground, axis, index as f64 / count as f64);
        let jump_ratio = jump / (interior + 1e-6);
        if energy_ratio <= SEAM_ENERGY_LIMIT
            || (energy_ratio <= SEAM_VALLEY_ENERGY_LIMIT && jump_ratio >= SEAM_JUMP_LIMIT)
        {
            good_count += 1;
        }
    }
    let boundaries = count - 1;
    AxisCheck {
        all_good: good_count == boundaries,
        quality: good_count as f64 / boundaries as f64,
    }
}

fn combine_seam_quality(x: &AxisCheck, columns: u32, y: &AxisCheck, rows: u32) -> f64 {
    let mut sum = 0.0;
    let mut count = 0u32;
    if columns > 1 {
        sum += x.quality;
        count += 1;
    }
    if rows > 1 {
        sum += y.quality;
        count += 1;
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

struct CellMetrics {
    active: f64,
    adj_pear: f64,
}

fn boundary_stops(start: usize, end: usize, total: usize, cells: usize) -> Vec<usize> {
    (0..=cells)
        .map(|index| {
            let value =
                start as f64 + (end.saturating_sub(start)) as f64 * (index as f64 / cells as f64);
            (value.round() as i64).clamp(0, total as i64) as usize
        })
        .collect()
}

fn resize_cell(
    foreground: &ForegroundMap,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> [f64; DETECT_CELL_PIXELS] {
    let width = foreground.small_width;
    let stride = width + 1;
    let xs = boundary_stops(x0, x1, width, DETECT_CELL_SIZE);
    let ys = boundary_stops(y0, y1, foreground.small_height, DETECT_CELL_SIZE);
    let mut values = [0.0f64; DETECT_CELL_PIXELS];
    for grid_y in 0..DETECT_CELL_SIZE {
        let top = ys[grid_y];
        let bottom = ys[grid_y + 1];
        let height = bottom.saturating_sub(top).max(1);
        for grid_x in 0..DETECT_CELL_SIZE {
            let left = xs[grid_x];
            let right = xs[grid_x + 1];
            let width = right.saturating_sub(left).max(1);
            let sum = foreground.integral[bottom * stride + right]
                - foreground.integral[top * stride + right]
                - foreground.integral[bottom * stride + left]
                + foreground.integral[top * stride + left];
            values[grid_y * DETECT_CELL_SIZE + grid_x] = sum / (width * height) as f64;
        }
    }
    values
}

fn cell_pearson(a: &[f64; DETECT_CELL_PIXELS], b: &[f64; DETECT_CELL_PIXELS]) -> Option<f64> {
    let count = DETECT_CELL_PIXELS as f64;
    let mean_a = a.iter().sum::<f64>() / count;
    let mean_b = b.iter().sum::<f64>() / count;
    let mut covariance = 0.0;
    let mut variance_a = 0.0;
    let mut variance_b = 0.0;
    for index in 0..DETECT_CELL_PIXELS {
        let delta_a = a[index] - mean_a;
        let delta_b = b[index] - mean_b;
        covariance += delta_a * delta_b;
        variance_a += delta_a * delta_a;
        variance_b += delta_b * delta_b;
    }
    let denominator = (variance_a * variance_b).sqrt();
    if denominator < 1e-6 {
        None
    } else {
        Some((covariance / denominator).clamp(-1.0, 1.0))
    }
}

fn evaluate_cells(foreground: &ForegroundMap, columns: u32, rows: u32) -> CellMetrics {
    let columns = columns as usize;
    let rows = rows as usize;
    let xs = boundary_stops(0, foreground.small_width, foreground.small_width, columns);
    let ys = boundary_stops(0, foreground.small_height, foreground.small_height, rows);
    let mut active_count = 0usize;
    let mut pair_sum = 0.0;
    let mut pair_count = 0usize;
    let mut previous: Option<([f64; DETECT_CELL_PIXELS], bool)> = None;
    for row in 0..rows {
        for column in 0..columns {
            let cell = resize_cell(foreground, xs[column], xs[column + 1], ys[row], ys[row + 1]);
            let norm = cell.iter().map(|value| value * value).sum::<f64>().sqrt();
            let active = norm > 1e-3;
            if active {
                active_count += 1;
            }
            if let Some((previous_cell, previous_active)) = &previous
                && *previous_active
                && active
                && let Some(value) = cell_pearson(previous_cell, &cell)
            {
                pair_sum += value;
                pair_count += 1;
            }
            previous = Some((cell, active));
        }
    }
    let total = (columns * rows) as f64;
    CellMetrics {
        active: active_count as f64 / total,
        adj_pear: if pair_count > 0 {
            pair_sum / pair_count as f64
        } else {
            0.0
        },
    }
}

struct GridCandidate {
    columns: u32,
    rows: u32,
    cell_w: u32,
    cell_h: u32,
    active: f64,
    adj_pear: f64,
    seam_quality: f64,
    confidence: f64,
}

fn candidate_confidence(candidate: &GridCandidate) -> f64 {
    let coherence = candidate.adj_pear.clamp(0.0, 1.0);
    let count_norm =
        ((candidate.columns as f64 * candidate.rows as f64).log2() / 4.0).clamp(0.0, 1.0);
    let raw = 0.42 * coherence + 0.22 * candidate.seam_quality.clamp(0.0, 1.0) + 0.36 * count_norm;
    raw.clamp(0.5, 0.94)
}

fn evaluate_grid_candidate(
    foreground: &ForegroundMap,
    width: u32,
    height: u32,
    columns: u32,
    rows: u32,
    seam_quality: f64,
) -> Option<GridCandidate> {
    if columns == 0 || rows == 0 || (columns == 1 && rows == 1) {
        return None;
    }
    let cell_w = width / columns;
    let cell_h = height / rows;
    if cell_w < DETECT_MIN_CELL_PX || cell_h < DETECT_MIN_CELL_PX {
        return None;
    }
    let slot_count = (columns as u64).checked_mul(rows as u64)?;
    if slot_count > DETECT_MAX_SLOTS {
        return None;
    }
    let layout = LayoutParams::default();
    if !preview_layout_fits_any_columns(
        slot_count,
        cell_w as u64,
        cell_h as u64,
        layout,
        columns as u64,
    ) {
        return None;
    }
    let metrics = evaluate_cells(foreground, columns, rows);
    Some(GridCandidate {
        columns,
        rows,
        cell_w,
        cell_h,
        active: metrics.active,
        adj_pear: metrics.adj_pear,
        seam_quality,
        confidence: 0.0,
    })
}

fn detect_regular_grid_candidates(
    decoded: &crate::preview::media::DecodedSource,
    primary: &[crate::assets::frames::SourceFileInfo],
) -> Vec<(CandidateKind, DetectFrameStructureCandidate)> {
    let Some(foreground) = ForegroundMap::from_decoded(decoded) else {
        return Vec::new();
    };
    let width = decoded.pixels.width;
    let height = decoded.pixels.height;
    let max_columns = (width / DETECT_MIN_CELL_PX).min(DETECT_MAX_DIVISIONS) as usize;
    let max_rows = (height / DETECT_MIN_CELL_PX).min(DETECT_MAX_DIVISIONS) as usize;
    if max_columns == 0 || max_rows == 0 {
        return Vec::new();
    }
    let mut x_checks = vec![
        AxisCheck {
            all_good: true,
            quality: 1.0,
        };
        max_columns + 1
    ];
    let mut y_checks = vec![
        AxisCheck {
            all_good: true,
            quality: 1.0,
        };
        max_rows + 1
    ];
    for (count, check) in x_checks.iter_mut().enumerate().skip(2) {
        *check = axis_check(&foreground, Axis::X, count as u32);
    }
    for (count, check) in y_checks.iter_mut().enumerate().skip(2) {
        *check = axis_check(&foreground, Axis::Y, count as u32);
    }
    let x_allowed: Vec<u32> = std::iter::once(1)
        .chain(
            (2..=max_columns)
                .filter(|count| x_checks[*count].all_good)
                .map(|count| count as u32),
        )
        .collect();
    let y_allowed: Vec<u32> = std::iter::once(1)
        .chain(
            (2..=max_rows)
                .filter(|count| y_checks[*count].all_good)
                .map(|count| count as u32),
        )
        .collect();
    let mut qualifying: Vec<GridCandidate> = Vec::new();
    for &columns in &x_allowed {
        for &rows in &y_allowed {
            if columns == 1 && rows == 1 {
                continue;
            }
            let seam_quality = combine_seam_quality(
                &x_checks[columns as usize],
                columns,
                &y_checks[rows as usize],
                rows,
            );
            if let Some(candidate) =
                evaluate_grid_candidate(&foreground, width, height, columns, rows, seam_quality)
                && candidate.active >= DETECT_ACTIVE_MIN
                && candidate.adj_pear >= DETECT_COHERENCE_MIN
            {
                qualifying.push(candidate);
            }
        }
    }
    if qualifying.is_empty() {
        qualifying = detect_full_bleed_fallback(
            &foreground,
            width,
            height,
            &x_checks,
            &y_checks,
            &x_allowed,
            &y_allowed,
            max_columns,
            max_rows,
        );
    }
    let mut seen = BTreeSet::new();
    qualifying.retain(|candidate| seen.insert((candidate.columns, candidate.rows)));
    for candidate in &mut qualifying {
        candidate.confidence = candidate_confidence(candidate);
    }
    qualifying.sort_by(|left, right| {
        right
            .confidence
            .partial_cmp(&left.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.columns.cmp(&left.columns))
            .then_with(|| right.rows.cmp(&left.rows))
    });
    qualifying.truncate(DETECT_MAX_CANDIDATES);
    let projection = match foreground.source {
        ForegroundSource::Alpha => "alpha",
        ForegroundSource::Luminance => "luminance",
    };
    let mut candidates = Vec::new();
    for candidate in qualifying {
        let grid = GridSpec {
            columns: candidate.columns,
            rows: candidate.rows,
            origin: [0, 0],
            cell: [candidate.cell_w, candidate.cell_h],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        };
        let key_width = frame_key_width((candidate.columns * candidate.rows) as usize);
        let mut empty_keys = Vec::new();
        let mut sequence_frames = Vec::new();
        let cell_w = candidate.cell_w as usize;
        let cell_h = candidate.cell_h as usize;
        for row in 0..candidate.rows as usize {
            for column in 0..candidate.columns as usize {
                let index = row * candidate.columns as usize + column;
                let key = format!("f{index:0key_width$}");
                let nonempty = foreground.cell_has_fg(
                    column * cell_w,
                    row * cell_h,
                    (column + 1) * cell_w,
                    (row + 1) * cell_h,
                );
                if nonempty {
                    sequence_frames.push(key);
                } else {
                    empty_keys.push(key);
                }
            }
        }
        if sequence_frames.is_empty() {
            continue;
        }
        let spec = FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(grid),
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
                label: format!(
                    "{} projection {}x{}",
                    projection, candidate.columns, candidate.rows
                ),
                confidence: candidate.confidence,
                frame_structure: spec,
                frame_structure_summary: normalized.summary,
                warnings: vec![timing_assumed_warning()],
            },
        ));
    }
    candidates
}

#[allow(clippy::too_many_arguments)]
fn detect_full_bleed_fallback(
    foreground: &ForegroundMap,
    width: u32,
    height: u32,
    x_checks: &[AxisCheck],
    y_checks: &[AxisCheck],
    x_allowed: &[u32],
    y_allowed: &[u32],
    max_columns: usize,
    max_rows: usize,
) -> Vec<GridCandidate> {
    let mut fallback = Vec::new();
    let y_splits: Vec<u32> = y_allowed
        .iter()
        .copied()
        .filter(|count| *count > 1)
        .collect();
    for rows in y_splits {
        let baseline = evaluate_cells(foreground, 1, rows).adj_pear;
        for columns in 2..=max_columns as u32 {
            let seam_quality = combine_seam_quality(
                &x_checks[columns as usize],
                columns,
                &y_checks[rows as usize],
                rows,
            );
            if let Some(candidate) =
                evaluate_grid_candidate(foreground, width, height, columns, rows, seam_quality)
                && candidate.active >= DETECT_ACTIVE_MIN
                && candidate.adj_pear >= DETECT_FALLBACK_COHERENCE_MIN
                && candidate.adj_pear >= baseline + DETECT_FALLBACK_IMPROVEMENT
            {
                fallback.push(candidate);
            }
        }
    }
    let x_splits: Vec<u32> = x_allowed
        .iter()
        .copied()
        .filter(|count| *count > 1)
        .collect();
    for columns in x_splits {
        let baseline = evaluate_cells(foreground, columns, 1).adj_pear;
        for rows in 2..=max_rows as u32 {
            let seam_quality = combine_seam_quality(
                &x_checks[columns as usize],
                columns,
                &y_checks[rows as usize],
                rows,
            );
            if let Some(candidate) =
                evaluate_grid_candidate(foreground, width, height, columns, rows, seam_quality)
                && candidate.active >= DETECT_ACTIVE_MIN
                && candidate.adj_pear >= DETECT_FALLBACK_COHERENCE_MIN
                && candidate.adj_pear >= baseline + DETECT_FALLBACK_IMPROVEMENT
            {
                fallback.push(candidate);
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_bitmap_finds_faint_pixels_across_word_boundaries() {
        let width = 128usize;
        let height = 8usize;
        let words_per_row = width.div_ceil(64);
        let mut bitmap = vec![0u64; height * words_per_row];
        // Pixel (67, 3): word 1, bit 3; only rects containing it should match.
        bitmap[3 * words_per_row + 1] |= 1u64 << 3;
        assert!(!any_foreground_in_rect(
            &bitmap,
            words_per_row,
            width,
            height,
            0,
            0,
            64,
            8
        ));
        assert!(any_foreground_in_rect(
            &bitmap,
            words_per_row,
            width,
            height,
            64,
            3,
            96,
            4
        ));
        assert!(any_foreground_in_rect(
            &bitmap,
            words_per_row,
            width,
            height,
            67,
            3,
            68,
            4
        ));
        assert!(!any_foreground_in_rect(
            &bitmap,
            words_per_row,
            width,
            height,
            68,
            3,
            128,
            8
        ));
    }

    #[test]
    fn preview_layout_filter_rejects_candidates_that_cannot_render() {
        let layout = LayoutParams::default();
        assert!(!preview_layout_fits(485 * 287, 4, 4, 4, layout));
        assert!(!preview_layout_fits(24_340, 24_340, 4, 4, layout));
        assert!(preview_layout_fits(16, 4, 64, 64, layout));
        assert!(preview_layout_fits(8, 8, 64, 64, layout));
        assert!(preview_layout_fits(12, 12, 4, 4, layout));
        // A 1024-frame 128px grid does not fit at 4 columns but does at 16.
        assert!(!preview_layout_fits(1024, 4, 128, 128, layout));
        assert!(preview_layout_fits_any_columns(1024, 128, 128, layout, 16));
    }
}
