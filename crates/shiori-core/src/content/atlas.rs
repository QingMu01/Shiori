//! Spritesheet and atlas parsers: Aseprite JSON, TexturePacker JSON, LibGDX
//! `.atlas` and Spine `.atlas`. All output is mapped onto the existing
//! FrameMap/Sequence model and validated by `frames`.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentDependency, ContentParseState, ContentPreviewState, ErrorCode,
    FileRole, FrameMapView, FrameSpec, FrameStructureMode, FrameStructureSpec,
    FrameStructureSummary, FrameView, GridSpec, Point, Rect, SequenceSpec, SequenceView, Size,
};

use super::{
    FormatDescriptor, PackageFile, ParsedContent, format_descriptor, resolve_package_dependency,
    warning_with,
};
use crate::assets::frames::SourceFileInfo;

fn parse_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", reason)
        .with_detail("field", "source")
}

fn dependency_error(path: &str, kind: &str) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        format!("package dependency `{path}` is missing"),
    )
    .with_detail("reason", "missing_dependency")
    .with_detail("dependency", path.to_string())
    .with_detail("dependency_kind", kind.to_string())
}

fn file_infos(files: &[PackageFile]) -> Vec<SourceFileInfo> {
    files
        .iter()
        .map(|file| SourceFileInfo {
            role: file.role,
            ordinal: file.ordinal,
            width: file.width(),
            height: file.height(),
        })
        .collect()
}

fn apply_structure(
    parsed: &mut ParsedContent,
    spec: &FrameStructureSpec,
    files: &[PackageFile],
) -> Result<(), ApiError> {
    let normalized =
        crate::assets::frames::normalize_frame_structure_with_files(spec, &file_infos(files))?;
    parsed.asset_class = AssetClass::FrameSequence;
    parsed.frame_map = normalized.frame_map;
    parsed.sequences = normalized.sequences;
    parsed.default_sequence = normalized.default_sequence;
    parsed.frame_structure_summary = normalized.summary;
    parsed
        .warnings
        .extend(super::from_import_warnings(normalized.warnings));
    Ok(())
}

fn register_dependency(
    parsed: &mut ParsedContent,
    dependency_kind: &str,
    reference: &str,
    file: &PackageFile,
) {
    parsed.dependencies.push(ContentDependency {
        kind: dependency_kind.to_string(),
        path: reference.to_string(),
        present: true,
        file_role: Some(file.role),
        file_ordinal: file.ordinal,
    });
}

fn frame_key_from_name(name: &str, used: &mut HashSet<String>) -> String {
    let trimmed = name.trim();
    let base = if trimmed.is_empty() {
        "frame".to_string()
    } else {
        trimmed.to_string()
    };
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}#{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

#[allow(dead_code)]
fn file_stem(name: &str) -> String {
    let file_name = name.rsplit('/').next().unwrap_or(name);
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}

fn parse_rect_value(value: &Value, keys: &[&str], reason: &str) -> Result<Rect, ApiError> {
    let Some(object) = value.as_object() else {
        return Err(parse_error(reason, "expected rectangle object"));
    };
    let get = |names: &[&str]| -> Option<u64> {
        for name in names {
            if let Some(found) = object.get(*name).and_then(Value::as_u64) {
                return Some(found);
            }
            if let Some(found) = object.get(*name).and_then(Value::as_f64)
                && found >= 0.0
                && found.fract() == 0.0
            {
                return Some(found as u64);
            }
        }
        None
    };
    let x = get(&["x"]).ok_or_else(|| parse_error(reason, "rectangle is missing x"))?;
    let y = get(&["y"]).ok_or_else(|| parse_error(reason, "rectangle is missing y"))?;
    let width =
        get(&["w", "width"]).ok_or_else(|| parse_error(reason, "rectangle is missing width"))?;
    let height =
        get(&["h", "height"]).ok_or_else(|| parse_error(reason, "rectangle is missing height"))?;
    if width == 0 || height == 0 {
        return Err(parse_error(
            reason,
            "rectangle width/height must be positive",
        ));
    }
    if x > u32::MAX as u64
        || y > u32::MAX as u64
        || width > u32::MAX as u64
        || height > u32::MAX as u64
    {
        return Err(parse_error(
            reason,
            "rectangle exceeds supported coordinate range",
        ));
    }
    let _ = keys;
    Ok(Rect {
        x: x as u32,
        y: y as u32,
        width: width as u32,
        height: height as u32,
    })
}

fn parse_size_value(value: &Value, reason: &str) -> Result<Size, ApiError> {
    let Some(object) = value.as_object() else {
        return Err(parse_error(reason, "expected size object"));
    };
    let get = |names: &[&str]| -> Option<u64> {
        for name in names {
            if let Some(found) = object.get(*name).and_then(Value::as_u64) {
                return Some(found);
            }
            if let Some(found) = object.get(*name).and_then(Value::as_f64)
                && found >= 0.0
                && found.fract() == 0.0
            {
                return Some(found as u64);
            }
        }
        None
    };
    let width = get(&["w", "width"]).ok_or_else(|| parse_error(reason, "size is missing width"))?;
    let height =
        get(&["h", "height"]).ok_or_else(|| parse_error(reason, "size is missing height"))?;
    if width == 0 || height == 0 || width > u32::MAX as u64 || height > u32::MAX as u64 {
        return Err(parse_error(reason, "size must be positive integer"));
    }
    Ok(Size {
        width: width as u32,
        height: height as u32,
    })
}

fn parse_point_value(value: &Value, reason: &str) -> Result<Point, ApiError> {
    let Some(object) = value.as_object() else {
        return Err(parse_error(reason, "expected point object"));
    };
    let get_signed = |name: &str| -> Option<i64> {
        if let Some(found) = object.get(name).and_then(Value::as_i64) {
            return Some(found);
        }
        object
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.fract() == 0.0)
            .map(|value| value as i64)
    };
    let x = get_signed("x").ok_or_else(|| parse_error(reason, "point is missing x"))?;
    let y = get_signed("y").ok_or_else(|| parse_error(reason, "point is missing y"))?;
    if x < i32::MIN as i64 || x > i32::MAX as i64 || y < i32::MIN as i64 || y > i32::MAX as i64 {
        return Err(parse_error(reason, "point exceeds supported range"));
    }
    Ok(Point {
        x: x as i32,
        y: y as i32,
    })
}

fn content_frame_size(rect: Rect, rotated: bool) -> Size {
    if rotated {
        Size {
            width: rect.height,
            height: rect.width,
        }
    } else {
        Size {
            width: rect.width,
            height: rect.height,
        }
    }
}

fn map_sprite_entry(
    entry: &Value,
    key: &str,
    reason: &str,
) -> Result<(FrameSpec, Option<i32>), ApiError> {
    let object = entry
        .as_object()
        .ok_or_else(|| parse_error(reason, "frame entry must be an object"))?;
    let frame_value = object
        .get("frame")
        .ok_or_else(|| parse_error(reason, "frame entry is missing `frame`"))?;
    let rect = parse_rect_value(frame_value, &["x", "y", "w", "h"], reason)?;
    let rotated = object
        .get("rotated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content_size = content_frame_size(rect, rotated);
    let source_size = match object
        .get("sourceSize")
        .or_else(|| object.get("source_size"))
    {
        Some(value) if !value.is_null() => Some(parse_size_value(value, reason)?),
        _ => None,
    };
    let sprite_source = match object
        .get("spriteSourceSize")
        .or_else(|| object.get("sprite_source_size"))
    {
        Some(value) if !value.is_null() => {
            Some(parse_rect_value(value, &["x", "y", "w", "h"], reason)?)
        }
        _ => None,
    };
    let trimmed = object
        .get("trimmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let untrimmed = source_size.unwrap_or(content_size);
    let mut trim = None;
    if let Some(sprite) = sprite_source {
        let differs = trimmed
            || sprite.x != 0
            || sprite.y != 0
            || sprite.width != content_size.width
            || sprite.height != content_size.height
            || untrimmed != content_size;
        if differs {
            if sprite.width != content_size.width || sprite.height != content_size.height {
                return Err(parse_error(
                    reason,
                    "spriteSourceSize does not match the frame content size",
                ));
            }
            trim = Some(sprite);
        }
    }
    let source_size = source_size.filter(|size| {
        *size != content_size || trim.is_some_and(|trim| trim.x != 0 || trim.y != 0) || trimmed
    });
    let pivot = if let Some(value) = object.get("pivot") {
        if value.is_object() {
            let object = value
                .as_object()
                .ok_or_else(|| parse_error(reason, "invalid pivot"))?;
            let px = object
                .get("x")
                .and_then(Value::as_f64)
                .ok_or_else(|| parse_error(reason, "pivot is missing x"))?;
            let py = object
                .get("y")
                .and_then(Value::as_f64)
                .ok_or_else(|| parse_error(reason, "pivot is missing y"))?;
            let normalized = (0.0..=1.0).contains(&px) && (0.0..=1.0).contains(&py);
            let (x, y) = if normalized {
                (
                    (px * untrimmed.width as f64).round() as i64,
                    (py * untrimmed.height as f64).round() as i64,
                )
            } else {
                (px.round() as i64, py.round() as i64)
            };
            Some(Point {
                x: x.clamp(0, untrimmed.width as i64) as i32,
                y: y.clamp(0, untrimmed.height as i64) as i32,
            })
        } else {
            None
        }
    } else {
        None
    };
    let duration = object
        .get("duration")
        .and_then(Value::as_u64)
        .map(|value| value as i32);
    Ok((
        FrameSpec {
            key: key.to_string(),
            source_file: None,
            source_file_ordinal: None,
            rect: Some(rect),
            rotated: rotated.then_some(true),
            trim,
            source_size,
            pivot,
            empty: None,
        },
        duration,
    ))
}

pub fn looks_like_aseprite(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(frames) = object.get("frames") else {
        return false;
    };
    let has_frames = match frames {
        Value::Array(items) => {
            !items.is_empty() && items.iter().all(|item| item.get("frame").is_some())
        }
        Value::Object(map) => {
            !map.is_empty() && map.values().all(|item| item.get("frame").is_some())
        }
        _ => false,
    };
    if !has_frames {
        return false;
    }
    let meta = object.get("meta").and_then(Value::as_object);
    let has_tags = meta
        .map(|meta| meta.get("frameTags").is_some())
        .unwrap_or(false);
    let has_aseprite_app = meta
        .map(|meta| {
            meta.get("app")
                .and_then(Value::as_str)
                .map(|app| app.to_ascii_lowercase().contains("aseprite"))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let has_duration = match frames {
        Value::Array(items) => items.iter().any(|item| item.get("duration").is_some()),
        Value::Object(map) => map.values().any(|item| item.get("duration").is_some()),
        _ => false,
    };
    has_tags || has_aseprite_app || has_duration
}

pub fn looks_like_tpsheet(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(textures) = object.get("textures").and_then(Value::as_array) else {
        return false;
    };
    !textures.is_empty()
        && textures.iter().any(|texture| {
            texture
                .get("sprites")
                .and_then(Value::as_array)
                .is_some_and(|sprites| !sprites.is_empty())
        })
}

pub fn looks_like_texture_packer(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(frames) = object.get("frames") else {
        return false;
    };
    let has_frames = match frames {
        Value::Array(items) => {
            !items.is_empty()
                && items
                    .iter()
                    .all(|item| item.get("frame").is_some() && item.get("filename").is_some())
        }
        Value::Object(map) => {
            !map.is_empty() && map.values().all(|item| item.get("frame").is_some())
        }
        _ => false,
    };
    if !has_frames {
        return false;
    }
    let meta = object.get("meta").and_then(Value::as_object);
    meta.is_some()
}

fn frames_entries(value: &Value, reason: &str) -> Result<Vec<(String, Value)>, ApiError> {
    let Some(object) = value.as_object() else {
        return Err(parse_error(reason, "atlas JSON must be an object"));
    };
    let Some(frames) = object.get("frames") else {
        return Err(parse_error(reason, "atlas JSON is missing `frames`"));
    };
    let mut entries = Vec::new();
    match frames {
        Value::Array(items) => {
            if items.is_empty() {
                return Err(parse_error(reason, "atlas frames must not be empty"));
            }
            for (index, item) in items.iter().enumerate() {
                let name = item
                    .get("filename")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("frame_{index:04}"));
                entries.push((name, item.clone()));
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                return Err(parse_error(reason, "atlas frames must not be empty"));
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for key in keys {
                entries.push((key.clone(), map.get(key).cloned().unwrap_or(Value::Null)));
            }
        }
        _ => return Err(parse_error(reason, "`frames` must be an array or object")),
    }
    Ok(entries)
}

fn resolve_page(
    primary: &PackageFile,
    files: &[PackageFile],
    meta: Option<&Map<String, Value>>,
    primary_file_name: &str,
) -> Result<(PackageFile, String), ApiError> {
    let reference = meta
        .and_then(|meta| meta.get("image"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            let parent = primary
                .relative_path
                .rsplit_once('/')
                .map(|(dir, _)| format!("{dir}/"))
                .unwrap_or_default();
            format!("{parent}{}.png", file_stem(primary_file_name))
        });
    let Some(page) = resolve_package_dependency(files, primary, &reference) else {
        return Err(dependency_error(&reference, "texture"));
    };
    if page.role == FileRole::Primary {
        return Err(dependency_error(&reference, "texture"));
    }
    Ok((page.clone(), reference))
}

pub fn parse_aseprite(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("aseprite_json").expect("aseprite descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let value: Value = serde_json::from_slice(&primary.bytes).map_err(|error| {
        parse_error(
            "invalid_aseprite_json",
            format!("invalid Aseprite JSON: {error}"),
        )
    })?;
    parsed.format_version = value
        .get("meta")
        .and_then(|meta| meta.get("version"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let meta = value.get("meta").and_then(Value::as_object);
    let (page, page_reference) = resolve_page(primary, files, meta, &primary.relative_path)?;
    register_dependency(&mut parsed, "texture", &page_reference, &page);
    let entries = frames_entries(&value, "invalid_aseprite_json")?;
    let mut used_keys = HashSet::new();
    let mut frames_spec = Vec::with_capacity(entries.len());
    let mut keys_in_order = Vec::with_capacity(entries.len());
    let mut durations = Vec::with_capacity(entries.len());
    let mut frame_records = Vec::with_capacity(entries.len());
    for (name, entry) in &entries {
        let key = frame_key_from_name(&file_stem(name), &mut used_keys);
        let (mut frame, duration) = map_sprite_entry(entry, &key, "invalid_aseprite_json")?;
        frame.source_file = Some(page.role);
        frame.source_file_ordinal = Some(page.ordinal);
        if let Some(pivot) = meta
            .and_then(|meta| meta.get("pivot"))
            .and_then(|pivot| parse_point_value(pivot, "invalid_aseprite_json").ok())
            .or_else(|| {
                entry
                    .get("pivot")
                    .and_then(|pivot| parse_point_value(pivot, "invalid_aseprite_json").ok())
            })
        {
            frame.pivot = Some(pivot);
        }
        keys_in_order.push(key.clone());
        durations.push(duration.unwrap_or(100).max(1) as u32);
        frame_records
            .push(json!({"key": key, "name": name, "rect": frame.rect, "rotated": frame.rotated}));
        frames_spec.push(frame);
    }
    let mut sequences_spec = Vec::new();
    let frame_tags = meta
        .and_then(|meta| meta.get("frameTags"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if frame_tags.is_empty() {
        sequences_spec.push(SequenceSpec {
            name: "default".to_string(),
            frames: keys_in_order.clone(),
            fps: None,
            frame_durations_ms: Some(durations.clone()),
            loop_play: true,
            pivot: None,
        });
    } else {
        let mut used_sequence_names = HashSet::new();
        for (tag_index, tag) in frame_tags.iter().enumerate() {
            let tag_object = tag.as_object().ok_or_else(|| {
                parse_error("invalid_aseprite_json", "frameTags entry must be an object")
            })?;
            let raw_name = tag_object
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tag");
            let base = if raw_name.trim().is_empty() {
                format!("tag_{tag_index}")
            } else {
                raw_name.trim().to_string()
            };
            let mut name = base.clone();
            let mut suffix = 2u32;
            while !used_sequence_names.insert(name.clone()) {
                name = format!("{base}#{suffix}");
                suffix += 1;
            }
            let from = tag_object.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
            let to = tag_object
                .get("to")
                .and_then(Value::as_u64)
                .unwrap_or((entries.len().saturating_sub(1)) as u64) as usize;
            if from >= entries.len() || to >= entries.len() || from > to {
                return Err(parse_error(
                    "invalid_aseprite_json",
                    format!("frame tag `{name}` has out-of-range frames"),
                ));
            }
            let direction = tag_object
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("forward");
            let order: Vec<usize> = match direction {
                "reverse" => (from..=to).rev().collect(),
                "pingpong" => {
                    let mut order: Vec<usize> = (from..=to).collect();
                    if to > from {
                        order.extend((from + 1..to).rev());
                    }
                    order
                }
                "pingpong_reverse" => {
                    let mut order: Vec<usize> = (from..=to).rev().collect();
                    if to > from {
                        order.extend((from + 1..to).rev());
                    }
                    order
                }
                _ => (from..=to).collect(),
            };
            let frames_out: Vec<String> = order
                .iter()
                .map(|index| keys_in_order[*index].clone())
                .collect();
            let durations_out: Vec<u32> = order.iter().map(|index| durations[*index]).collect();
            let loop_play = match tag_object.get("repeat") {
                Some(Value::Bool(value)) => *value,
                Some(Value::Number(number)) => number.as_i64().unwrap_or(1) != 0,
                _ => true,
            };
            sequences_spec.push(SequenceSpec {
                name,
                frames: frames_out,
                fps: None,
                frame_durations_ms: Some(durations_out),
                loop_play,
                pivot: None,
            });
        }
    }
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames_spec),
        sequences: Some(sequences_spec),
    };
    apply_structure(&mut parsed, &spec, files)?;
    parsed.parse_state = ContentParseState::Parsed;
    parsed.preview_state = ContentPreviewState::Ready;
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "pages": [page.relative_path],
        "frame_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
        "frames": frame_records,
        "frame_tags": frame_tags,
        "source_rect_convention": "atlas pixels; rotated means 90 degrees clockwise display rotation",
    });
    Ok(parsed)
}

fn parse_tpsheet_rect(value: &Value, reason: &str) -> Result<(u32, u32, u32, u32), ApiError> {
    let object = value
        .as_object()
        .ok_or_else(|| parse_error(reason, "tpsheet region must be an object"))?;
    let number = |key: &str| -> Option<i64> {
        object.get(key).and_then(|entry| {
            entry.as_i64().or_else(|| {
                entry
                    .as_f64()
                    .filter(|v| v.fract() == 0.0)
                    .map(|v| v as i64)
            })
        })
    };
    let x = number("x").ok_or_else(|| parse_error(reason, "tpsheet region is missing x"))?;
    let y = number("y").ok_or_else(|| parse_error(reason, "tpsheet region is missing y"))?;
    let w = number("w").ok_or_else(|| parse_error(reason, "tpsheet region is missing w"))?;
    let h = number("h").ok_or_else(|| parse_error(reason, "tpsheet region is missing h"))?;
    if x < 0 || y < 0 || w <= 0 || h <= 0 {
        return Err(parse_error(
            reason,
            "tpsheet region must have non-negative origin and positive size",
        ));
    }
    Ok((x as u32, y as u32, w as u32, h as u32))
}

pub fn parse_tpsheet(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("tpsheet").expect("tpsheet descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let value: Value = serde_json::from_slice(&primary.bytes).map_err(|error| {
        parse_error(
            "invalid_tpsheet_json",
            format!("invalid .tpsheet JSON: {error}"),
        )
    })?;
    let textures = value
        .get("textures")
        .and_then(Value::as_array)
        .filter(|textures| !textures.is_empty())
        .ok_or_else(|| parse_error("invalid_tpsheet_json", ".tpsheet has no texture pages"))?;
    let mut pages: Vec<(FileRole, u32, String)> = Vec::with_capacity(textures.len());
    for texture in textures {
        let image = texture
            .get("image")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| {
                parse_error("invalid_tpsheet_json", ".tpsheet texture page has no image")
            })?;
        let page = resolve_package_dependency(files, primary, image)
            .ok_or_else(|| dependency_error(image, "texture"))?;
        if page.role == FileRole::Primary {
            return Err(dependency_error(image, "texture"));
        }
        register_dependency(&mut parsed, "texture", image, page);
        pages.push((page.role, page.ordinal, page.relative_path.clone()));
    }
    let mut used_keys = HashSet::new();
    let mut frames_spec = Vec::new();
    let mut keys_in_order = Vec::new();
    let mut frame_records = Vec::new();
    let mut key_by_name = BTreeMap::new();
    for (page_index, texture) in textures.iter().enumerate() {
        let sprites = texture
            .get("sprites")
            .and_then(Value::as_array)
            .ok_or_else(|| parse_error("invalid_tpsheet_json", ".tpsheet page has no sprites"))?;
        if sprites.is_empty() {
            return Err(parse_error(
                "invalid_tpsheet_json",
                ".tpsheet texture page has no sprites",
            ));
        }
        let (page_role, page_ordinal, page_path) = &pages[page_index];
        for sprite in sprites {
            let filename = sprite
                .get("filename")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| {
                    parse_error("invalid_tpsheet_json", ".tpsheet sprite has no filename")
                })?;
            let region = sprite.get("region").ok_or_else(|| {
                parse_error("invalid_tpsheet_json", ".tpsheet sprite has no region")
            })?;
            let (x, y, width, height) = parse_tpsheet_rect(region, "invalid_tpsheet_json")?;
            let rect = Rect {
                x,
                y,
                width,
                height,
            };
            let mut trim = None;
            let mut source_size = None;
            if let Some(margin) = sprite.get("margin").filter(|margin| !margin.is_null()) {
                let object = margin.as_object().ok_or_else(|| {
                    parse_error("invalid_tpsheet_json", "tpsheet margin must be an object")
                })?;
                let number = |key: &str| -> Option<i64> {
                    object.get(key).and_then(|entry| {
                        entry.as_i64().or_else(|| {
                            entry
                                .as_f64()
                                .filter(|v| v.fract() == 0.0)
                                .map(|v| v as i64)
                        })
                    })
                };
                let margin_x = number("x").unwrap_or(0).max(0) as u32;
                let margin_y = number("y").unwrap_or(0).max(0) as u32;
                let margin_w = number("w").unwrap_or(0).max(0) as u32;
                let margin_h = number("h").unwrap_or(0).max(0) as u32;
                if margin_x != 0 || margin_y != 0 || margin_w != 0 || margin_h != 0 {
                    let out_w = width.saturating_add(margin_w);
                    let out_h = height.saturating_add(margin_h);
                    source_size = Some(Size {
                        width: out_w,
                        height: out_h,
                    });
                    trim = Some(Rect {
                        x: margin_x,
                        y: margin_y,
                        width,
                        height,
                    });
                }
            }
            let key = frame_key_from_name(&file_stem(filename), &mut used_keys);
            let frame = FrameSpec {
                key: key.clone(),
                source_file: Some(*page_role),
                source_file_ordinal: Some(*page_ordinal),
                rect: Some(rect),
                rotated: None,
                trim,
                source_size,
                pivot: None,
                empty: None,
            };
            key_by_name.insert(filename.to_string(), key.clone());
            key_by_name.insert(file_stem(filename), key.clone());
            key_by_name
                .entry(filename.rsplit('/').next().unwrap_or(filename).to_string())
                .or_insert_with(|| key.clone());
            keys_in_order.push(key.clone());
            frame_records.push(json!({
                "key": key,
                "name": filename,
                "page_index": page_index,
                "page": page_path,
                "rect": frame.rect,
                "trim": frame.trim,
                "source_size": frame.source_size,
            }));
            frames_spec.push(frame);
        }
    }
    let mut used_sequence_names = HashSet::new();
    used_sequence_names.insert("default".to_string());
    let mut sequences_spec = vec![SequenceSpec {
        name: "default".to_string(),
        frames: keys_in_order.clone(),
        fps: Some(12.0),
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    }];
    let animations = value
        .get("animations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for (animation_index, animation) in animations.iter().enumerate() {
        let name = animation
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("animation_{animation_index}"));
        let mut frames = Vec::new();
        let mut missing = Vec::new();
        if let Some(items) = animation.get("frames").and_then(Value::as_array) {
            for item in items {
                let Some(raw) = item.as_str() else {
                    continue;
                };
                let Some(key) = key_by_name
                    .get(raw)
                    .or_else(|| key_by_name.get(&file_stem(raw)))
                else {
                    missing.push(raw.to_string());
                    continue;
                };
                frames.push(key.clone());
            }
        }
        if !missing.is_empty() {
            parsed.warnings.push(warning_with(
                "tpsheet_animation_frame_missing",
                format!(
                    "animation `{name}` references frames missing from the atlas: {}",
                    missing.join(", ")
                ),
                json!({"animation": name, "missing": missing}),
            ));
        }
        if frames.is_empty() {
            continue;
        }
        let sequence_name = frame_key_from_name(&name, &mut used_sequence_names);
        if sequence_name != name {
            parsed.warnings.push(warning_with(
                "duplicate_sequence_name",
                format!("animation sequence `{name}` disambiguated as `{sequence_name}`"),
                json!({"sequence": name, "disambiguated": sequence_name}),
            ));
        }
        sequences_spec.push(SequenceSpec {
            name: sequence_name,
            frames,
            fps: Some(12.0),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        });
    }
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames_spec),
        sequences: Some(sequences_spec),
    };
    apply_structure(&mut parsed, &spec, files)?;
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "page_count": pages.len(),
        "pages": pages
            .iter()
            .map(|(role, ordinal, path)| json!({"role": role, "ordinal": ordinal, "path": path}))
            .collect::<Vec<_>>(),
        "frame_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
        "frames": frame_records,
        "source_rect_convention": "atlas page pixels; margin restores trimmed padding",
    });
    Ok(parsed)
}

pub fn parse_texture_packer(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("texture_packer_json").expect("texturepacker descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let value: Value = serde_json::from_slice(&primary.bytes).map_err(|error| {
        parse_error(
            "invalid_texture_packer_json",
            format!("invalid TexturePacker JSON: {error}"),
        )
    })?;
    let meta = value.get("meta").and_then(Value::as_object);
    let (page, page_reference) = resolve_page(primary, files, meta, &primary.relative_path)?;
    register_dependency(&mut parsed, "texture", &page_reference, &page);
    let entries = frames_entries(&value, "invalid_texture_packer_json")?;
    let mut used_keys = HashSet::new();
    let mut frames_spec = Vec::with_capacity(entries.len());
    let mut keys = Vec::with_capacity(entries.len());
    let mut frame_records = Vec::new();
    for (name, entry) in &entries {
        let key = frame_key_from_name(&file_stem(name), &mut used_keys);
        let (mut frame, _) = map_sprite_entry(entry, &key, "invalid_texture_packer_json")?;
        frame.source_file = Some(page.role);
        frame.source_file_ordinal = Some(page.ordinal);
        keys.push(key.clone());
        frame_records.push(json!({"key": key, "name": name, "rect": frame.rect, "rotated": frame.rotated, "pivot": frame.pivot}));
        frames_spec.push(frame);
    }
    let fps = meta
        .and_then(|meta| meta.get("fps"))
        .and_then(Value::as_f64)
        .filter(|fps| *fps > 0.0 && *fps <= 1000.0)
        .unwrap_or(12.0);
    let sequences_spec = vec![SequenceSpec {
        name: "default".to_string(),
        frames: keys.clone(),
        fps: Some(fps),
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    }];
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames_spec),
        sequences: Some(sequences_spec),
    };
    apply_structure(&mut parsed, &spec, files)?;
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "pages": [page.relative_path],
        "frame_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
        "frames": frame_records,
        "source_rect_convention": "atlas pixels; rotated means 90 degrees clockwise display rotation",
    });
    Ok(parsed)
}

fn is_image_filename(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".bmp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn split_list(line: &str) -> Vec<String> {
    line.split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn parse_pair_i64(line: &str) -> Option<(i64, i64)> {
    let parts = split_list(line);
    if parts.len() < 2 {
        return None;
    }
    Some((parts[0].parse().ok()?, parts[1].parse().ok()?))
}

fn unsupported_rotation_error(raw: &str) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        format!(
            "atlas region rotation `{raw}` is not supported; only 0 and 90 degrees can be represented"
        ),
    )
    .with_detail("reason", "unsupported_atlas_rotation")
    .with_detail("field", "source")
    .with_detail("rotation", raw.to_string())
}

fn parse_rotate_value(raw: &str) -> Result<bool, ApiError> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "true" | "yes" | "1" | "90" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => {
            if let Ok(angle) = lower.parse::<i64>() {
                match angle {
                    0 => Ok(false),
                    90 => Ok(true),
                    _ => Err(unsupported_rotation_error(raw)),
                }
            } else {
                Err(parse_error(
                    "invalid_atlas",
                    "rotate must be a boolean, 0, or 90",
                ))
            }
        }
    }
}

fn parse_degrees_value(raw: &str) -> Result<bool, ApiError> {
    let value = raw
        .trim()
        .parse::<i64>()
        .map_err(|_| parse_error("invalid_atlas", "degrees must be an integer rotation angle"))?;
    match value {
        0 => Ok(false),
        90 => Ok(true),
        _ => Err(unsupported_rotation_error(raw)),
    }
}

fn validate_four_int_values(value: &str, what: &str) -> Result<(), ApiError> {
    let parts = split_list(value);
    if parts.len() != 4 {
        return Err(parse_error(
            "invalid_atlas",
            format!("{what} must have four integers"),
        ));
    }
    for part in parts {
        let number = part
            .parse::<i64>()
            .map_err(|_| parse_error("invalid_atlas", format!("{what} must be integers")))?;
        if number < 0 {
            return Err(parse_error(
                "invalid_atlas",
                format!("{what} values must be non-negative"),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct RegionLine {
    name: String,
    page_index: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    rotated: bool,
    trim: Option<Rect>,
    source_size: Option<Size>,
    pivot: Option<Point>,
    index: Option<i64>,
    split: Option<Value>,
    pad: Option<Value>,
}

#[derive(Debug, Clone)]
struct AtlasPage {
    name: String,
    size: Option<(u32, u32)>,
}

fn parse_region_props(
    name: String,
    page_index: usize,
    props: &BTreeMap<String, String>,
    _spine_style: bool,
) -> Result<RegionLine, ApiError> {
    let mut rect_x = 0u32;
    let mut rect_y = 0u32;
    let mut packed_w = 0u32;
    let mut packed_h = 0u32;
    let mut source_size = None;
    let mut trim = None;
    let mut rotate_value: Option<String> = None;
    let mut degrees_value: Option<String> = None;
    let mut index = None;
    let mut split_value = None;
    let mut pad_value = None;
    let mut pivot_raw: Option<String> = None;
    let mut size_value: Option<String> = None;
    let mut offset_value: Option<String> = None;
    let mut orig_value: Option<String> = None;
    let mut bounds_value: Option<String> = None;
    let mut offsets_value: Option<String> = None;
    for (key, value) in props {
        match key.as_str() {
            "rotate" => rotate_value = Some(value.clone()),
            "degrees" => degrees_value = Some(value.clone()),
            "bounds" => bounds_value = Some(value.clone()),
            "xy" => {
                let (x, y) = parse_pair_i64(value)
                    .ok_or_else(|| parse_error("invalid_atlas", "xy must be two integers"))?;
                if x < 0 || y < 0 {
                    return Err(parse_error("invalid_atlas", "xy must be non-negative"));
                }
                rect_x = x as u32;
                rect_y = y as u32;
            }
            "size" => size_value = Some(value.clone()),
            "orig" => orig_value = Some(value.clone()),
            "offset" => offset_value = Some(value.clone()),
            "offsets" => offsets_value = Some(value.clone()),
            "index" => index = value.parse::<i64>().ok(),
            "split" => {
                validate_four_int_values(value, "split")?;
                split_value = Some(Value::String(value.clone()));
            }
            "pad" => {
                validate_four_int_values(value, "pad")?;
                pad_value = Some(Value::String(value.clone()));
            }
            "pivot" => pivot_raw = Some(value.clone()),
            _ => {}
        }
    }
    let rotate_flag = rotate_value
        .as_deref()
        .map(parse_rotate_value)
        .transpose()?;
    let degrees_flag = degrees_value
        .as_deref()
        .map(parse_degrees_value)
        .transpose()?;
    let rotated = match (rotate_flag, degrees_flag) {
        (Some(rotate), Some(degrees)) => {
            if rotate != degrees {
                return Err(parse_error(
                    "invalid_atlas",
                    "rotate and degrees disagree on region rotation",
                ));
            }
            rotate
        }
        (Some(rotate), None) => rotate,
        (None, Some(degrees)) => degrees,
        (None, None) => false,
    };
    let parse_two = |text: &str, what: &str| -> Result<(u32, u32), ApiError> {
        let parts = split_list(text);
        if parts.len() != 2 {
            return Err(parse_error(
                "invalid_atlas",
                format!("{what} must be two integers"),
            ));
        }
        let w: i64 = parts[0]
            .parse()
            .map_err(|_| parse_error("invalid_atlas", format!("{what} must be integers")))?;
        let h: i64 = parts[1]
            .parse()
            .map_err(|_| parse_error("invalid_atlas", format!("{what} must be integers")))?;
        if w <= 0 || h <= 0 || w > u32::MAX as i64 || h > u32::MAX as i64 {
            return Err(parse_error(
                "invalid_atlas",
                format!("{what} must be positive integers"),
            ));
        }
        Ok((w as u32, h as u32))
    };
    if let Some(bounds) = bounds_value {
        let parts = split_list(&bounds);
        if parts.len() != 4 {
            return Err(parse_error(
                "invalid_atlas",
                "bounds must have four integers",
            ));
        }
        let values: Vec<u32> = parts
            .iter()
            .map(|part| {
                part.parse::<u32>()
                    .map_err(|_| parse_error("invalid_atlas", "bounds must be integers"))
            })
            .collect::<Result<_, _>>()?;
        rect_x = values[0];
        rect_y = values[1];
        packed_w = values[2];
        packed_h = values[3];
        if packed_w == 0 || packed_h == 0 {
            return Err(parse_error(
                "invalid_atlas",
                "bounds width/height must be positive",
            ));
        }
        if size_value.is_some() {
            // `bounds` is the packed rectangle; `size` is accepted as the
            // unrotated content size only for validation/metadata.
            let (w, h) = parse_two(size_value.as_deref().unwrap_or(""), "size")?;
            let content = content_frame_size(
                Rect {
                    x: 0,
                    y: 0,
                    width: packed_w,
                    height: packed_h,
                },
                rotated,
            );
            if (w, h) != (content.width, content.height) {
                // Keep bounds geometry authoritative; note the discrepancy.
                let _ = (w, h);
            }
        }
    } else if let Some(size) = size_value.as_deref() {
        let (sw, sh) = parse_two(size, "region size")?;
        if rotated {
            packed_w = sh;
            packed_h = sw;
        } else {
            packed_w = sw;
            packed_h = sh;
        }
    } else if let Some(offsets) = offsets_value.as_deref() {
        let parts = split_list(offsets);
        if parts.len() == 4 {
            let _ = parts;
        }
    }
    if packed_w == 0 || packed_h == 0 {
        return Err(parse_error(
            "invalid_atlas",
            "region is missing xy/size or bounds",
        ));
    }
    if let Some(orig) = orig_value.as_deref() {
        let (w, h) = parse_two(orig, "orig")?;
        source_size = Some(Size {
            width: w,
            height: h,
        });
    }
    let content = content_frame_size(
        Rect {
            x: 0,
            y: 0,
            width: packed_w,
            height: packed_h,
        },
        rotated,
    );
    if let Some(offset) = offset_value.as_deref() {
        let (ox, oy) = parse_pair_i64(offset)
            .ok_or_else(|| parse_error("invalid_atlas", "offset must be two integers"))?;
        if ox < 0 || oy < 0 {
            return Err(parse_error("invalid_atlas", "offset must be non-negative"));
        }
        let untrimmed = source_size.unwrap_or_else(|| Size {
            width: content.width + ox as u32,
            height: content.height + oy as u32,
        });
        if source_size.is_none() && (ox != 0 || oy != 0 || untrimmed != content) {
            source_size = Some(untrimmed);
        }
        if ox != 0 || oy != 0 || untrimmed != content {
            trim = Some(Rect {
                x: ox as u32,
                y: oy as u32,
                width: content.width,
                height: content.height,
            });
        }
    }
    if let Some(offsets) = offsets_value.as_deref() {
        // Spine 4 offsets: x, y, width, height in the original image.
        let parts = split_list(offsets);
        if parts.len() == 4 {
            let values: Vec<i64> = parts
                .iter()
                .map(|part| {
                    part.parse::<i64>()
                        .map_err(|_| parse_error("invalid_atlas", "offsets must be integers"))
                })
                .collect::<Result<_, _>>()?;
            if values[0] < 0 || values[1] < 0 || values[2] <= 0 || values[3] <= 0 {
                return Err(parse_error(
                    "invalid_atlas",
                    "offsets must be non-negative with positive size",
                ));
            }
            let content_dims = content;
            if values[2] != content_dims.width as i64 || values[3] != content_dims.height as i64 {
                return Err(parse_error(
                    "invalid_atlas",
                    "offsets size does not match region content size",
                ));
            }
            if source_size.is_none() {
                source_size = Some(Size {
                    width: (values[0] + values[2]) as u32,
                    height: (values[1] + values[3]) as u32,
                });
            }
            if values[0] != 0 || values[1] != 0 || source_size != Some(content) {
                trim = Some(Rect {
                    x: values[0] as u32,
                    y: values[1] as u32,
                    width: content.width,
                    height: content.height,
                });
            }
        }
    }
    let mut pivot = None;
    if let Some(raw) = pivot_raw {
        let parts = split_list(&raw);
        if parts.len() == 2 {
            let x: f64 = parts[0].parse().unwrap_or(-1.0);
            let y: f64 = parts[1].parse().unwrap_or(-1.0);
            if x >= 0.0 && y >= 0.0 {
                let untrimmed = source_size.unwrap_or(content);
                if x <= 1.0 && y <= 1.0 {
                    pivot = Some(Point {
                        x: (x * untrimmed.width as f64).round() as i32,
                        y: (y * untrimmed.height as f64).round() as i32,
                    });
                } else {
                    pivot = Some(Point {
                        x: x.round() as i32,
                        y: y.round() as i32,
                    });
                }
            }
        }
    }
    let source_size = source_size.filter(|size| *size != content || trim.is_some());
    Ok(RegionLine {
        name,
        page_index,
        x: rect_x,
        y: rect_y,
        width: packed_w,
        height: packed_h,
        rotated,
        trim,
        source_size,
        pivot,
        index,
        split: split_value,
        pad: pad_value,
    })
}

fn parse_atlas_text(
    _primary: &PackageFile,
    text: &str,
    spine_style: bool,
) -> Result<(Vec<AtlasPage>, Vec<RegionLine>), ApiError> {
    let mut pages: Vec<AtlasPage> = Vec::new();
    let mut regions: Vec<RegionLine> = Vec::new();
    let mut pending_page: Option<(String, BTreeMap<String, String>)> = None;
    let mut current_region: Option<(String, BTreeMap<String, String>)> = None;
    let mut have_page = false;
    let flush_page = |pending: &mut Option<(String, BTreeMap<String, String>)>,
                      pages: &mut Vec<AtlasPage>| {
        if let Some((name, props)) = pending.take() {
            let size = props.get("size").and_then(|size| {
                let parts = split_list(size);
                if parts.len() == 2 {
                    Some((parts[0].parse::<u32>().ok()?, parts[1].parse::<u32>().ok()?))
                } else {
                    None
                }
            });
            pages.push(AtlasPage { name, size });
        }
    };
    let flush_region = |region: &mut Option<(String, BTreeMap<String, String>)>,
                        regions: &mut Vec<RegionLine>,
                        page_index: usize|
     -> Result<(), ApiError> {
        if let Some((name, props)) = region.take() {
            regions.push(parse_region_props(name, page_index, &props, spine_style)?);
        }
        Ok(())
    };
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if let Some((_, props)) = current_region.as_mut() {
                props.insert(key, value);
            } else if let Some((_, props)) = pending_page.as_mut() {
                props.insert(key, value);
            } else {
                return Err(parse_error(
                    "invalid_atlas",
                    "atlas property appears before a page header",
                ));
            }
            continue;
        }
        // Header line (page or region).
        if is_image_filename(trimmed) || (!have_page && !raw_line.starts_with(' ')) {
            let page_index = pages.len();
            flush_region(&mut current_region, &mut regions, page_index)?;
            flush_page(&mut pending_page, &mut pages);
            pending_page = Some((trimmed.to_string(), BTreeMap::new()));
            have_page = true;
            continue;
        }
        if !have_page {
            return Err(parse_error(
                "invalid_atlas",
                "atlas region appears before a page header",
            ));
        }
        let page_index = if pending_page.is_some() {
            pages.len()
        } else {
            pages.len().saturating_sub(1)
        };
        flush_region(&mut current_region, &mut regions, page_index)?;
        current_region = Some((trimmed.to_string(), BTreeMap::new()));
    }
    let final_page_index = if pending_page.is_some() {
        pages.len()
    } else {
        pages.len().saturating_sub(1)
    };
    flush_region(&mut current_region, &mut regions, final_page_index)?;
    flush_page(&mut pending_page, &mut pages);
    if pages.is_empty() {
        return Err(parse_error(
            "invalid_atlas",
            "atlas contains no page header",
        ));
    }
    if regions.is_empty() {
        return Err(parse_error("invalid_atlas", "atlas contains no regions"));
    }
    Ok((pages, regions))
}

pub fn detect_atlas_format(
    primary: &PackageFile,
    files: &[PackageFile],
) -> &'static FormatDescriptor {
    let lower_name = primary.relative_path.to_ascii_lowercase();
    let text = String::from_utf8_lossy(&primary.bytes);
    let lower_text = text.to_ascii_lowercase();
    let has_spine_fields = lower_text.contains("bounds:")
        || lower_text.contains("offsets:")
        || lower_text.contains("degrees:");
    let has_index_fields = lower_text
        .lines()
        .any(|line| line.trim_start().starts_with("index:"));
    let has_skeleton = files.iter().any(|file| {
        file.role == FileRole::Skeleton
            || file.relative_path.to_ascii_lowercase().ends_with(".json")
    });
    let mut seen_names = HashSet::new();
    let mut duplicate = false;
    let mut in_props = false;
    let mut page = true;
    let mut have_page = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if trimmed.contains(':') {
            in_props = true;
            continue;
        }
        if indented {
            continue;
        }
        if is_image_filename(trimmed) || (!have_page && !in_props) {
            have_page = true;
            page = true;
            in_props = false;
            continue;
        }
        if page && in_props {
            page = false;
        }
        if !trimmed.contains(':') && !seen_names.insert(trimmed.to_string()) {
            duplicate = true;
        }
    }
    if lower_name.contains("spine")
        || has_spine_fields
        || (duplicate && !has_index_fields)
        || (has_skeleton && lower_name.ends_with(".atlas"))
    {
        format_descriptor("spine_atlas").expect("spine descriptor")
    } else {
        format_descriptor("libgdx_atlas").expect("libgdx descriptor")
    }
}

fn parse_unified_atlas(
    primary: &PackageFile,
    files: &[PackageFile],
    spine_style: bool,
    format_id: &str,
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor(format_id).expect("atlas descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let text_bytes = primary
        .bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&primary.bytes);
    let text = std::str::from_utf8(text_bytes)
        .map_err(|_| parse_error("invalid_atlas", "atlas description is not valid UTF-8"))?;
    let (pages, regions) = parse_atlas_text(primary, text, spine_style)?;
    let mut page_files: Vec<Option<(PackageFile, String)>> = Vec::with_capacity(pages.len());
    for page in &pages {
        let reference = page.name.clone();
        let Some(file) = resolve_package_dependency(files, primary, &reference) else {
            return Err(dependency_error(&reference, "texture"));
        };
        if file.role == FileRole::Primary {
            return Err(dependency_error(&reference, "texture"));
        }
        if let Some((expected_w, expected_h)) = page.size
            && (file.width() != expected_w || file.height() != expected_h)
        {
            parsed.warnings.push(warning_with(
                "texture_size_mismatch",
                format!(
                    "page `{reference}` size {}x{} differs from atlas header {expected_w}x{expected_h}",
                    file.width(),
                    file.height()
                ),
                json!({
                    "page": reference,
                    "actual": {"width": file.width(), "height": file.height()},
                    "declared": {"width": expected_w, "height": expected_h},
                }),
            ));
        }
        register_dependency(&mut parsed, "texture", &reference, file);
        page_files.push(Some((file.clone(), reference)));
    }
    let mut used_keys = HashSet::new();
    let mut frames_spec = Vec::with_capacity(regions.len());
    let mut keys = Vec::with_capacity(regions.len());
    let mut frame_records = Vec::new();
    for region in &regions {
        if !spine_style
            && (region.index == Some(-1) || region.split.is_some() || region.pad.is_some())
        {
            parsed.warnings.push(warning_with(
                "atlas_nine_patch_not_represented",
                format!(
                    "region `{}` contains nine-patch index/split/pad data; values are recorded in profile statistics but not mapped to FrameMap geometry",
                    region.name
                ),
                json!({
                    "region": region.name,
                    "index": region.index,
                    "split": region.split,
                    "pad": region.pad,
                }),
            ));
        }
        let Some((page_file, _)) = page_files
            .get(region.page_index)
            .and_then(|entry| entry.as_ref())
        else {
            return Err(parse_error(
                "invalid_atlas",
                "region references an unknown page",
            ));
        };
        let key = frame_key_from_name(&region.name, &mut used_keys);
        if key != region.name {
            parsed.warnings.push(warning_with(
                "duplicate_region_name",
                format!(
                    "duplicate region name `{}` disambiguated as `{key}`",
                    region.name
                ),
                json!({"region": region.name, "frame_key": key}),
            ));
        }
        let frame = FrameSpec {
            key: key.clone(),
            source_file: Some(page_file.role),
            source_file_ordinal: Some(page_file.ordinal),
            rect: Some(Rect {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
            }),
            rotated: region.rotated.then_some(true),
            trim: region.trim,
            source_size: region.source_size,
            pivot: region.pivot,
            empty: None,
        };
        keys.push(key.clone());
        frame_records.push(json!({
            "key": key,
            "region": region.name,
            "page_index": region.page_index,
            "page": page_file.relative_path,
            "index": region.index,
            "split": region.split,
            "pad": region.pad,
        }));
        frames_spec.push(frame);
    }
    let mut sequences_spec = vec![SequenceSpec {
        name: "default".to_string(),
        frames: keys.clone(),
        fps: Some(12.0),
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    }];
    if !spine_style {
        let mut indexed_groups: BTreeMap<String, Vec<(i64, usize)>> = BTreeMap::new();
        for (region_index, region) in regions.iter().enumerate() {
            if let Some(index) = region.index
                && index >= 0
            {
                indexed_groups
                    .entry(region.name.clone())
                    .or_default()
                    .push((index, region_index));
            }
        }
        let mut used_sequence_names = HashSet::new();
        used_sequence_names.insert("default".to_string());
        for (name, mut members) in indexed_groups {
            if members.len() < 2 {
                continue;
            }
            members.sort_by_key(|(index, region_index)| (*index, *region_index));
            let sequence_frames: Vec<String> = members
                .iter()
                .map(|(_, region_index)| keys[*region_index].clone())
                .collect();
            let sequence_name = frame_key_from_name(&name, &mut used_sequence_names);
            if sequence_name != name {
                parsed.warnings.push(warning_with(
                    "duplicate_sequence_name",
                    format!("indexed region sequence `{name}` disambiguated as `{sequence_name}`"),
                    json!({"sequence": name, "disambiguated": sequence_name}),
                ));
            }
            sequences_spec.push(SequenceSpec {
                name: sequence_name,
                frames: sequence_frames,
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            });
        }
    }
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames_spec),
        sequences: Some(sequences_spec),
    };
    apply_structure(&mut parsed, &spec, files)?;
    if parsed.warnings.iter().any(|warning| {
        warning.code == "texture_size_mismatch"
            || warning.code == "atlas_nine_patch_not_represented"
    }) {
        parsed.parse_state = ContentParseState::Partial;
        parsed.preview_state = ContentPreviewState::Partial;
    }
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "page_count": pages.len(),
        "pages": pages.iter().map(|page| json!({"name": page.name, "size": page.size})).collect::<Vec<_>>(),
        "frame_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
        "regions": frame_records,
        "source_rect_convention": "atlas pixels; rotated means 90 degrees clockwise display rotation",
    });
    Ok(parsed)
}

pub fn parse_libgdx_atlas(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    parse_unified_atlas(primary, files, false, "libgdx_atlas")
}

pub fn parse_spine_atlas(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    parse_unified_atlas(primary, files, true, "spine_atlas")
}

#[derive(Debug, Clone)]
pub(crate) struct SpineAtlasPageInfo {
    pub name: String,
    pub size: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub(crate) struct SpineAtlasRegionInfo {
    pub name: String,
    pub page_index: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rotated: bool,
    pub trim: Option<Rect>,
    pub source_size: Option<Size>,
}

#[derive(Debug, Clone)]
pub(crate) struct SpineAtlasData {
    pub pages: Vec<SpineAtlasPageInfo>,
    pub regions: Vec<SpineAtlasRegionInfo>,
}

/// Shared Spine atlas region parser used by the phase 5.3 skeleton package
/// parser; does not change the existing `spine_atlas` frame package behavior.
pub(crate) fn parse_spine_atlas_data(
    primary: &PackageFile,
    text: &str,
) -> Result<SpineAtlasData, ApiError> {
    let (pages, regions) = parse_atlas_text(primary, text, true)?;
    Ok(SpineAtlasData {
        pages: pages
            .into_iter()
            .map(|page| SpineAtlasPageInfo {
                name: page.name,
                size: page.size,
            })
            .collect(),
        regions: regions
            .into_iter()
            .map(|region| SpineAtlasRegionInfo {
                name: region.name,
                page_index: region.page_index,
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
                rotated: region.rotated,
                trim: region.trim,
                source_size: region.source_size,
            })
            .collect(),
    })
}

// Keep unused imports referenced for future grid conversion helpers.
#[allow(dead_code)]
fn _grid_placeholder(
    _: GridSpec,
    _: FrameView,
    _: FrameMapView,
    _: FrameStructureSummary,
    _: SequenceView,
    _: Map<String, Value>,
) {
}

#[cfg(test)]
mod tpsheet_tests {
    use super::*;

    fn package_file(
        role: FileRole,
        ordinal: u32,
        relative_path: &str,
        mime: &str,
        bytes: Vec<u8>,
        pixels: Option<crate::preview::media::DecodedPixels>,
    ) -> PackageFile {
        let sha = crate::process::auth::sha256_hex(&bytes);
        let facts = match &pixels {
            Some(pixels) => pixels
                .image()
                .technical_facts(sha.clone(), bytes.len() as u64),
            None => {
                crate::content::neutral_facts(mime.to_string(), bytes.len() as u64, sha.clone())
            }
        };
        PackageFile {
            role,
            ordinal,
            relative_path: relative_path.to_string(),
            name: relative_path
                .rsplit('/')
                .next()
                .unwrap_or(relative_path)
                .to_string(),
            mime: mime.to_string(),
            size_bytes: bytes.len() as u64,
            bytes,
            sha256: sha,
            technical_facts: facts,
            pixels,
        }
    }

    #[test]
    fn parses_tpsheet_frames_margins_and_animations() {
        let sheet = r#"{
  "textures": [
    {
      "image": "sheet.png",
      "sprites": [
        { "filename": "hero.png", "region": { "x": 0, "y": 0, "w": 8, "h": 8 }, "margin": { "x": 1, "y": 2, "w": 2, "h": 2 } },
        { "filename": "tile.png", "region": { "x": 8, "y": 0, "w": 4, "h": 4 } }
      ]
    }
  ],
  "animations": [ { "name": "run", "frames": ["hero.png", "tile.png"] } ]
}"#;
        let primary = package_file(
            FileRole::Primary,
            0,
            "sheet.tpsheet",
            "application/json",
            sheet.as_bytes().to_vec(),
            None,
        );
        let page = package_file(
            FileRole::Texture,
            0,
            "sheet.png",
            "image/png",
            Vec::new(),
            Some(crate::preview::media::DecodedPixels {
                mime: "image/png".to_string(),
                width: 16,
                height: 8,
                has_alpha_channel: true,
                total_pixel_count: 128,
                transparent_pixel_count: 0,
                rgba: vec![0; 16 * 8 * 4],
            }),
        );
        let parsed = parse_tpsheet(&primary, &[page]).expect("parse tpsheet");
        assert_eq!(parsed.format_id, "tpsheet");
        assert_eq!(parsed.asset_class, AssetClass::FrameSequence);
        assert_eq!(parsed.frame_map.frames.len(), 2);
        let hero = parsed
            .frame_map
            .frames
            .iter()
            .find(|frame| frame.key == "hero")
            .expect("hero frame");
        assert_eq!(hero.source_size.expect("source size").width, 10);
        let trim = hero.trim.expect("trim");
        assert_eq!((trim.x, trim.y, trim.width, trim.height), (1, 2, 8, 8));
        let run = parsed
            .sequences
            .iter()
            .find(|sequence| sequence.name == "run")
            .expect("run sequence");
        assert_eq!(run.frames, vec!["hero".to_string(), "tile".to_string()]);
    }
}
