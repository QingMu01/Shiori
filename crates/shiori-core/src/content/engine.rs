//! Engine description parsers: Godot 3/4 `.tres` resources and Unity
//! 2019.4+ text `.meta` spritesheets.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentDependency, ContentParseState, ContentPreviewState, ErrorCode,
    FileRole, FrameSpec, FrameStructureMode, FrameStructureSpec, Point, Rect, SequenceSpec, Size,
};

use super::{
    ContentWarning, PackageFile, ParsedContent, format_descriptor, resolve_package_dependency,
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

fn strip_prefix_names(namespace_path: &str) -> String {
    let trimmed = namespace_path.trim();
    trimmed
        .strip_prefix("res://")
        .or_else(|| trimmed.strip_prefix("user://"))
        .unwrap_or(trimmed)
        .to_string()
}

fn attribute_value(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = line[start..].trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ']')
            .unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn parse_rect2(value: &str, reason: &str) -> Option<Rect> {
    let start = value.find("Rect2(")? + "Rect2(".len();
    let end = value[start..].find(')')? + start;
    let parts: Vec<&str> = value[start..end].split(',').map(str::trim).collect();
    if parts.len() < 4 {
        return None;
    }
    let x: f64 = parts[0].parse().ok()?;
    let y: f64 = parts[1].parse().ok()?;
    let w: f64 = parts[2].parse().ok()?;
    let h: f64 = parts[3].parse().ok()?;
    if x < 0.0 || y < 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let _ = reason;
    Some(Rect {
        x: x.round() as u32,
        y: y.round() as u32,
        width: w.round() as u32,
        height: h.round() as u32,
    })
}

fn find_resource_reference(text: &str, key: &str) -> Option<String> {
    let start = text.find(key)?;
    let rest = &text[start + key.len()..];
    let rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=' || c == ':');
    let rest = rest.trim_start();
    let open = rest.find('(')?;
    let after = rest[open + 1..].trim_start();
    let quote = after.find('"')?;
    let quoted = &after[quote + 1..];
    let close = quoted.find('"')?;
    Some(quoted[..close].to_string())
}

fn extract_balanced(text: &str, open_index: usize, open: char, close: char) -> Option<&str> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let bytes = text.as_bytes();
    let mut index = open_index;
    let open_byte = open as u8;
    let close_byte = close as u8;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if byte == open_byte {
            depth += 1;
        } else if byte == close_byte {
            depth -= 1;
            if depth == 0 {
                return Some(&text[open_index + 1..index]);
            }
        }
        index += 1;
    }
    None
}

fn split_top_level_objects(text: &str) -> Vec<&str> {
    let mut objects = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'{'
            && let Some(inner) = extract_balanced(text, index, '{', '}')
        {
            objects.push(inner);
            index += inner.len() + 2;
            continue;
        }
        index += 1;
    }
    objects
}

fn parse_feature_attributes(line: &str) -> BTreeMap<String, String> {
    let mut attributes = BTreeMap::new();
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        while index < chars.len()
            && (chars[index].is_whitespace()
                || chars[index] == '['
                || chars[index] == ']'
                || chars[index] == ',')
        {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        let mut key = String::new();
        while index < chars.len()
            && chars[index] != '='
            && !chars[index].is_whitespace()
            && chars[index] != ']'
        {
            key.push(chars[index]);
            index += 1;
        }
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index < chars.len() && chars[index] == '=' {
            index += 1;
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
            let mut value = String::new();
            if index < chars.len() && (chars[index] == '"' || chars[index] == '\'') {
                let quote = chars[index];
                index += 1;
                while index < chars.len() && chars[index] != quote {
                    value.push(chars[index]);
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
            } else {
                while index < chars.len() && !chars[index].is_whitespace() && chars[index] != ']' {
                    value.push(chars[index]);
                    index += 1;
                }
            }
            if !key.is_empty() {
                attributes.insert(key, value);
            }
        } else if key.is_empty() {
            index += 1;
        }
    }
    attributes
}

#[derive(Debug, Clone)]
struct GodotFrameSource {
    key: String,
    file: PackageFile,
    rect: Rect,
}

impl GodotFrameSource {
    fn spec(&self) -> FrameSpec {
        FrameSpec {
            key: self.key.clone(),
            source_file: Some(self.file.role),
            source_file_ordinal: Some(self.file.ordinal),
            rect: Some(self.rect),
            rotated: None,
            trim: None,
            source_size: None,
            pivot: None,
            empty: None,
        }
    }
}

fn parse_godot_frame_list(value: &str, reason: &str) -> Option<(Vec<(String, f64)>, bool)> {
    let frames_key = value.find("\"frames\"")?;
    let rest = &value[frames_key + "\"frames\"".len()..];
    let bracket = rest.find('[')?;
    let frames_text = extract_balanced(rest, bracket, '[', ']')?;
    let mut frames = Vec::new();
    for object in split_top_level_objects(frames_text) {
        let duration = find_number_field(object, "duration").unwrap_or(1.0);
        let texture = find_resource_reference(object, "texture")
            .or_else(|| find_resource_reference(object, "texture\""));
        if let Some(texture) = texture {
            frames.push((texture, duration));
        }
    }
    let loop_play = find_bool_field(value, "loop").unwrap_or(true);
    let _ = reason;
    Some((frames, loop_play))
}

fn find_number_field(text: &str, key: &str) -> Option<f64> {
    let pattern = format!("\"{key}\"");
    let start = text.find(&pattern)? + pattern.len();
    let rest =
        text[start..].trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '=');
    let end = rest
        .find(|c: char| {
            !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E')
        })
        .unwrap_or(rest.len());
    rest[..end].trim().parse::<f64>().ok()
}

fn find_bool_field(text: &str, key: &str) -> Option<bool> {
    let pattern = format!("\"{key}\"");
    let start = text.find(&pattern)? + pattern.len();
    let rest =
        text[start..].trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '=');
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn find_string_field(text: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    let start = text.find(&pattern)? + pattern.len();
    let rest =
        text[start..].trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '=');
    let rest = rest.strip_prefix('&').unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

pub fn parse_godot_tres(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("godot_tres").expect("godot descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let bytes = primary
        .bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&primary.bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| parse_error("invalid_godot_tres", "Godot resource is not valid UTF-8"))?;
    let first_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    if !first_line.starts_with("[gd_resource") {
        return Err(parse_error(
            "invalid_godot_tres",
            "file is not a Godot text resource ([gd_resource])",
        ));
    }
    let format_version = attribute_value(first_line, "format").unwrap_or_else(|| "3".to_string());
    match format_version.as_str() {
        "2" | "3" => {}
        other => {
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                format!("Godot resource format {other} is not supported"),
            )
            .with_detail("reason", "unsupported_format_version")
            .with_detail("supported_versions", json!(["2", "3"])));
        }
    }
    parsed.format_version = Some(format!("godot_tres_format_{format_version}"));
    let resource_type = attribute_value(first_line, "type").unwrap_or_default();
    let mut ext_resources: BTreeMap<String, (String, String)> = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("[ext_resource") {
            continue;
        }
        let attrs = parse_feature_attributes(trimmed);
        let id = attrs.get("id").cloned().unwrap_or_default();
        let path = attrs
            .get("path")
            .cloned()
            .or_else(|| attrs.get("uid").cloned())
            .unwrap_or_default();
        let resource_kind = attrs.get("type").cloned().unwrap_or_default();
        if id.is_empty() || path.is_empty() {
            continue;
        }
        let reference = strip_prefix_names(&path);
        let Some(file) = resolve_package_dependency(files, primary, &reference) else {
            if resource_kind == "Texture2D"
                || resource_kind == "CompressedTexture2D"
                || resource_kind == "Texture"
            {
                return Err(dependency_error(&reference, "texture"));
            }
            parsed.dependencies.push(ContentDependency {
                kind: "resource".to_string(),
                path: reference.clone(),
                present: false,
                file_role: None,
                file_ordinal: 0,
            });
            parsed.warnings.push(warning_with(
                "missing_dependency",
                format!("resource dependency `{reference}` is not in the package"),
                json!({"dependency": reference, "type": resource_kind}),
            ));
            ext_resources.insert(id, (path.clone(), String::new()));
            continue;
        };
        if file.role == FileRole::Primary {
            return Err(dependency_error(&reference, "texture"));
        }
        parsed.dependencies.push(ContentDependency {
            kind: "resource".to_string(),
            path: reference.clone(),
            present: true,
            file_role: Some(file.role),
            file_ordinal: file.ordinal,
        });
        ext_resources.insert(id, (path.clone(), reference));
    }
    let mut sub_regions: BTreeMap<String, (String, Rect)> = BTreeMap::new();
    // Parse sub_resources.
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        if trimmed.starts_with("[sub_resource") {
            let attrs = parse_feature_attributes(trimmed);
            let id = attrs.get("id").cloned().unwrap_or_default();
            let sub_type = attrs.get("type").cloned().unwrap_or_default();
            let mut atlas_ref = None;
            let mut region = None;
            index += 1;
            while index < lines.len() && !lines[index].trim().starts_with('[') {
                let line = lines[index].trim();
                if line.contains("atlas") && line.contains("ExtResource") {
                    atlas_ref = find_resource_reference(line, "atlas");
                }
                if line.contains("region")
                    && let Some(equal) = line.find('=')
                    && let Some(rect) = parse_rect2(&line[equal + 1..], "invalid_godot_tres")
                {
                    region = Some(rect);
                }
                index += 1;
            }
            if sub_type == "AtlasTexture" {
                let Some(atlas_id) = atlas_ref else {
                    return Err(parse_error(
                        "invalid_godot_tres",
                        "AtlasTexture sub_resource is missing atlas",
                    ));
                };
                let Some((_, resolved)) = ext_resources.get(&atlas_id) else {
                    return Err(dependency_error(&atlas_id, "texture"));
                };
                if resolved.is_empty() {
                    return Err(dependency_error(&atlas_id, "texture"));
                }
                let Some(file) = resolve_package_dependency(files, primary, resolved) else {
                    return Err(dependency_error(resolved, "texture"));
                };
                let rect = region.unwrap_or(Rect {
                    x: 0,
                    y: 0,
                    width: file.width(),
                    height: file.height(),
                });
                sub_regions.insert(id, (resolved.clone(), rect));
            }
            continue;
        }
        if trimmed.starts_with("[resource]") {
            index += 1;
            break;
        }
        index += 1;
    }
    let mut used_keys: HashSet<String> = HashSet::new();
    let mut frame_sources: Vec<GodotFrameSource> = Vec::new();
    let mut frame_by_sub: HashMap<String, String> = HashMap::new();
    let resource_start = index.saturating_sub(1);
    let resource_text: String = lines[resource_start..].join("\n");

    if resource_type == "AtlasTexture" {
        let atlas_ref = find_resource_reference(&resource_text, "atlas")
            .ok_or_else(|| parse_error("invalid_godot_tres", "AtlasTexture is missing atlas"))?;
        let Some((_, resolved)) = ext_resources.get(&atlas_ref) else {
            return Err(dependency_error(&atlas_ref, "texture"));
        };
        let file = resolve_package_dependency(files, primary, resolved)
            .ok_or_else(|| dependency_error(resolved, "texture"))?
            .clone();
        let region = resource_text
            .lines()
            .find(|line| line.contains("region"))
            .and_then(|line| line.split_once('='))
            .and_then(|(_, value)| parse_rect2(value, "invalid_godot_tres"))
            .unwrap_or(Rect {
                x: 0,
                y: 0,
                width: file.width(),
                height: file.height(),
            });
        let key = "f00".to_string();
        used_keys.insert(key.clone());
        frame_sources.push(GodotFrameSource {
            key,
            file,
            rect: region,
        });
    } else if resource_type == "SpriteFrames" {
        // Determine which subresources are used, in first-appearance order.
        let anim_key = resource_text.find("animations").ok_or_else(|| {
            parse_error(
                "invalid_godot_tres",
                "SpriteFrames resource has no animations",
            )
        })?;
        let rest = &resource_text[anim_key + "animations".len()..];
        let bracket = rest.find('[').ok_or_else(|| {
            parse_error(
                "invalid_godot_tres",
                "SpriteFrames animations must be an array",
            )
        })?;
        let animations_text = extract_balanced(rest, bracket, '[', ']').ok_or_else(|| {
            parse_error(
                "invalid_godot_tres",
                "SpriteFrames animations array is not closed",
            )
        })?;
        let animation_objects = split_top_level_objects(animations_text);
        if animation_objects.is_empty() {
            return Err(parse_error(
                "invalid_godot_tres",
                "SpriteFrames animations array is empty",
            ));
        }
        let mut animation_specs = Vec::new();
        for object in animation_objects {
            let name = find_string_field(object, "name")
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| parse_error("invalid_godot_tres", "animation is missing name"))?;
            let speed = find_number_field(object, "speed")
                .filter(|speed| *speed > 0.0)
                .unwrap_or(5.0);
            let (frames, loop_play) = parse_godot_frame_list(object, "invalid_godot_tres")
                .ok_or_else(|| parse_error("invalid_godot_tres", "animation is missing frames"))?;
            if frames.is_empty() {
                return Err(parse_error(
                    "invalid_godot_tres",
                    format!("animation `{name}` has no frames"),
                ));
            }
            let mut sequence_frames = Vec::new();
            let mut durations = Vec::new();
            for (reference, duration) in frames {
                let Some((resolved, rect)) = sub_regions.get(&reference) else {
                    return Err(parse_error(
                        "invalid_godot_tres",
                        format!("animation `{name}` references unknown sub_resource `{reference}`"),
                    ));
                };
                let key = if let Some(existing) = frame_by_sub.get(&reference) {
                    existing.clone()
                } else {
                    let mut key = reference.clone();
                    if key.trim().is_empty() {
                        key = format!("frame_{}", frame_sources.len());
                    }
                    if used_keys.contains(&key) {
                        key = format!("{key}#{}", frame_sources.len());
                    }
                    while !used_keys.insert(key.clone()) {
                        key = format!("{key}_x");
                    }
                    let file = resolve_package_dependency(files, primary, resolved)
                        .ok_or_else(|| dependency_error(resolved, "texture"))?
                        .clone();
                    frame_sources.push(GodotFrameSource {
                        key: key.clone(),
                        file,
                        rect: *rect,
                    });
                    frame_by_sub.insert(reference.clone(), key.clone());
                    key
                };
                sequence_frames.push(key);
                let ms = ((duration.max(0.01) * 1000.0) / speed).round().max(1.0) as u32;
                durations.push(ms);
            }
            animation_specs.push((name, sequence_frames, durations, loop_play));
        }
        let frame_specs: Vec<FrameSpec> =
            frame_sources.iter().map(GodotFrameSource::spec).collect();
        let used_sequence_names =
            unique_sequence_names(animation_specs.iter().map(|(name, _, _, _)| name.as_str()));
        let sequences: Vec<SequenceSpec> = animation_specs
            .into_iter()
            .zip(used_sequence_names)
            .map(|((_, frames, durations, loop_play), name)| SequenceSpec {
                name,
                frames,
                fps: None,
                frame_durations_ms: Some(durations),
                loop_play,
                pivot: None,
            })
            .collect();
        let spec = FrameStructureSpec {
            mode: FrameStructureMode::Explicit,
            grid: None,
            empty_keys: None,
            frames: Some(frame_specs),
            sequences: Some(sequences),
        };
        apply_structure(&mut parsed, &spec, files)?;
        parsed.statistics = json!({
            "description_file": primary.relative_path,
            "resource_type": resource_type,
            "sub_resource_count": sub_regions.len(),
            "frame_count": parsed.frame_map.frames.len(),
            "sequence_count": parsed.sequences.len(),
        });
        if parsed
            .warnings
            .iter()
            .any(|warning| warning.code == "missing_dependency")
        {
            parsed.parse_state = ContentParseState::Partial;
            parsed.preview_state = ContentPreviewState::Partial;
        }
        return Ok(parsed);
    } else {
        return Err(parse_error(
            "invalid_godot_tres",
            format!("unsupported Godot resource type `{resource_type}`"),
        ));
    }

    let frame_specs: Vec<FrameSpec> = frame_sources.iter().map(GodotFrameSource::spec).collect();
    let keys: Vec<String> = frame_sources
        .iter()
        .map(|frame| frame.key.clone())
        .collect();
    let sequences = vec![SequenceSpec {
        name: "default".to_string(),
        frames: keys,
        fps: Some(12.0),
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    }];
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frame_specs),
        sequences: Some(sequences),
    };
    apply_structure(&mut parsed, &spec, files)?;
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "resource_type": resource_type,
        "frame_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
    });
    if parsed
        .warnings
        .iter()
        .any(|warning| warning.code == "missing_dependency")
    {
        parsed.parse_state = ContentParseState::Partial;
        parsed.preview_state = ContentPreviewState::Partial;
    }
    Ok(parsed)
}

fn unique_sequence_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut used = HashSet::new();
    let mut result = Vec::new();
    for name in names {
        let base = if name.trim().is_empty() {
            "animation".to_string()
        } else {
            name.trim().to_string()
        };
        let mut candidate = base.clone();
        let mut suffix = 2u32;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}#{suffix}");
            suffix += 1;
        }
        result.push(candidate);
    }
    result
}

// ---------------------------------------------------------------------------
// Unity 2019.4+ text .meta spritesheet
// ---------------------------------------------------------------------------

fn yaml_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix(key)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':')?;
    Some(rest.trim())
}

fn parse_yaml_rect_inline(value: &str) -> Option<Rect> {
    let start = value.find('{')?;
    let end = value.rfind('}')?;
    let inner = &value[start + 1..end];
    let mut map = BTreeMap::new();
    for part in inner.split(',') {
        if let Some((key, val)) = part.split_once(':') {
            map.insert(key.trim().to_string(), val.trim().to_string());
        }
    }
    let x: f64 = map.get("x")?.parse().ok()?;
    let y: f64 = map.get("y")?.parse().ok()?;
    let width: f64 = map.get("width")?.parse().ok()?;
    let height: f64 = map.get("height")?.parse().ok()?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Rect {
        x: x.round() as u32,
        y: y.round() as u32,
        width: width.round() as u32,
        height: height.round() as u32,
    })
}

fn parse_yaml_pivot(value: &str) -> Option<Point> {
    let start = value.find('{')?;
    let end = value.rfind('}')?;
    let inner = &value[start + 1..end];
    let mut map = BTreeMap::new();
    for part in inner.split(',') {
        if let Some((key, val)) = part.split_once(':') {
            map.insert(key.trim().to_string(), val.trim().to_string());
        }
    }
    let x: f64 = map.get("x")?.parse().ok()?;
    let y: f64 = map.get("y")?.parse().ok()?;
    Some(Point {
        x: (x * 1000.0).round() as i32,
        y: (y * 1000.0).round() as i32,
    })
}

pub fn parse_unity_meta(
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("unity_meta").expect("unity descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::FrameSequence,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let bytes = primary
        .bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&primary.bytes);
    let text = std::str::from_utf8(bytes)
        .map_err(|_| parse_error("invalid_unity_meta", "Unity .meta is not valid UTF-8"))?;
    if !text.contains("TextureImporter:") {
        return Err(parse_error(
            "invalid_unity_meta",
            "Unity .meta does not contain a TextureImporter section",
        ));
    }
    let image_reference = primary
        .relative_path
        .strip_suffix(".meta")
        .or_else(|| primary.name.strip_suffix(".meta"))
        .map(str::to_string)
        .ok_or_else(|| {
            parse_error(
                "invalid_unity_meta",
                "Unity .meta has no sibling texture name",
            )
        })?;
    let Some(texture) = resolve_package_dependency(files, primary, &image_reference) else {
        return Err(dependency_error(&image_reference, "texture"));
    };
    if texture.role == FileRole::Primary {
        return Err(dependency_error(&image_reference, "texture"));
    }
    if texture.pixels.is_none() {
        return Err(parse_error(
            "invalid_unity_meta",
            "Unity spritesheet texture must be a supported PNG image",
        ));
    }
    parsed.dependencies.push(ContentDependency {
        kind: "texture".to_string(),
        path: image_reference.clone(),
        present: true,
        file_role: Some(texture.role),
        file_ordinal: texture.ordinal,
    });
    let texture = texture.clone();
    let texture_height = texture.height();
    let mut sprite_mode: Option<i64> = None;
    let mut sprites: Vec<(String, Rect, Option<Point>)> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index];
        if let Some(value) = yaml_value(line, "spriteMode") {
            sprite_mode = value.parse::<i64>().ok();
        }
        if yaml_value(line, "sprites").is_some() && line.trim().starts_with("sprites:") {
            let base_indent = line.len() - line.trim_start().len();
            index += 1;
            let mut current: Option<(String, Option<Rect>, Option<Point>)> = None;
            while index < lines.len() {
                let candidate = lines[index];
                let trimmed = candidate.trim();
                if trimmed.is_empty() {
                    index += 1;
                    continue;
                }
                let indent = candidate.len() - candidate.trim_start().len();
                if indent <= base_indent && !trimmed.starts_with('-') {
                    break;
                }
                if let Some(rest) = trimmed.strip_prefix('-') {
                    if let Some((name, rect, pivot)) = current.take()
                        && let Some(rect) = rect
                    {
                        sprites.push((name, rect, pivot));
                    }
                    let rest = rest.trim();
                    if !rest.is_empty() {
                        current = Some((
                            rest.split_once(':')
                                .map(|(_, val)| val.trim().trim_matches('"').to_string())
                                .unwrap_or_default(),
                            None,
                            None,
                        ));
                    } else {
                        current = Some((String::new(), None, None));
                    }
                    index += 1;
                    continue;
                }
                if let Some((name, rect, pivot)) = current.as_mut() {
                    if let Some(value) = yaml_value(trimmed, "name") {
                        *name = value.trim_matches('"').to_string();
                    } else if let Some(value) = yaml_value(trimmed, "rect") {
                        if value.starts_with('{') {
                            *rect = parse_yaml_rect_inline(value);
                        } else {
                            // Block-style rect on following lines.
                            let rect_indent = indent;
                            let mut rx = None;
                            let mut ry = None;
                            let mut rw = None;
                            let mut rh = None;
                            let mut look = index + 1;
                            while look < lines.len() {
                                let sub = lines[look];
                                let sub_indent = sub.len() - sub.trim_start().len();
                                if sub_indent <= rect_indent && !sub.trim().is_empty() {
                                    break;
                                }
                                let sub_trimmed = sub.trim();
                                if let Some(v) = yaml_value(sub_trimmed, "x") {
                                    rx = v.parse::<f64>().ok();
                                } else if let Some(v) = yaml_value(sub_trimmed, "y") {
                                    ry = v.parse::<f64>().ok();
                                } else if let Some(v) = yaml_value(sub_trimmed, "width") {
                                    rw = v.parse::<f64>().ok();
                                } else if let Some(v) = yaml_value(sub_trimmed, "height") {
                                    rh = v.parse::<f64>().ok();
                                }
                                look += 1;
                            }
                            if let (Some(x), Some(y), Some(w), Some(h)) = (rx, ry, rw, rh)
                                && w > 0.0
                                && h > 0.0
                            {
                                *rect = Some(Rect {
                                    x: x.round() as u32,
                                    y: y.round() as u32,
                                    width: w.round() as u32,
                                    height: h.round() as u32,
                                });
                            }
                        }
                    } else if let Some(value) = yaml_value(trimmed, "pivot") {
                        if value.starts_with('{') {
                            *pivot = parse_yaml_pivot(value);
                        } else {
                            let pivot_indent = indent;
                            let mut px = None;
                            let mut py = None;
                            let mut look = index + 1;
                            while look < lines.len() {
                                let sub = lines[look];
                                let sub_indent = sub.len() - sub.trim_start().len();
                                if sub_indent <= pivot_indent && !sub.trim().is_empty() {
                                    break;
                                }
                                let sub_trimmed = sub.trim();
                                if let Some(v) = yaml_value(sub_trimmed, "x") {
                                    px = v.parse::<f64>().ok();
                                } else if let Some(v) = yaml_value(sub_trimmed, "y") {
                                    py = v.parse::<f64>().ok();
                                }
                                look += 1;
                            }
                            if let (Some(x), Some(y)) = (px, py) {
                                *pivot = Some(Point {
                                    x: (x * 1000.0).round() as i32,
                                    y: (y * 1000.0).round() as i32,
                                });
                            }
                        }
                    }
                }
                index += 1;
            }
            if let Some((name, rect, pivot)) = current.take()
                && let Some(rect) = rect
            {
                sprites.push((name, rect, pivot));
            }
            continue;
        }
        index += 1;
    }
    if sprites.is_empty() {
        if sprite_mode.unwrap_or(0) == 1 {
            sprites.push((
                "f00".to_string(),
                Rect {
                    x: 0,
                    y: 0,
                    width: texture.width(),
                    height: texture.height(),
                },
                None,
            ));
        } else {
            return Err(parse_error(
                "invalid_unity_meta",
                "Unity spritesheet contains no sprites",
            ));
        }
    }
    let mut used_keys = HashSet::new();
    let mut frames_spec = Vec::with_capacity(sprites.len());
    let mut keys = Vec::with_capacity(sprites.len());
    let mut records = Vec::new();
    for (sprite_index, (name, unity_rect, pivot)) in sprites.into_iter().enumerate() {
        // Unity texture coordinates have a bottom-left origin; FrameMap rects
        // use a top-left origin.
        let top = unity_rect
            .y
            .checked_add(unity_rect.height)
            .filter(|bottom| *bottom <= texture_height)
            .map(|bottom| texture_height - bottom)
            .ok_or_else(|| {
                parse_error(
                    "invalid_unity_meta",
                    "sprite rectangle exceeds the texture bounds",
                )
            })?;
        let rect = Rect {
            x: unity_rect.x,
            y: top,
            width: unity_rect.width,
            height: unity_rect.height,
        };
        let base = if name.trim().is_empty() {
            format!("sprite_{sprite_index}")
        } else {
            name.trim().to_string()
        };
        let mut key = base.clone();
        let mut suffix = 2u32;
        while !used_keys.insert(key.clone()) {
            key = format!("{base}#{suffix}");
            suffix += 1;
        }
        let pixel_pivot = pivot.map(|raw| Point {
            x: ((raw.x as f64 / 1000.0) * rect.width as f64).round() as i32,
            y: (((raw.y as f64 / 1000.0) * rect.height as f64).round() as i32),
        });
        let pivot = pivot.map(|raw| {
            let nx = raw.x as f64 / 1000.0;
            let ny = raw.y as f64 / 1000.0;
            Point {
                x: (nx * rect.width as f64)
                    .round()
                    .clamp(0.0, rect.width as f64) as i32,
                // Unity pivot y is measured from the bottom edge.
                y: ((1.0 - ny) * rect.height as f64)
                    .round()
                    .clamp(0.0, rect.height as f64) as i32,
            }
        });
        let _ = pixel_pivot;
        frames_spec.push(FrameSpec {
            key: key.clone(),
            source_file: Some(texture.role),
            source_file_ordinal: Some(texture.ordinal),
            rect: Some(rect),
            rotated: None,
            trim: None,
            source_size: None,
            pivot,
            empty: None,
        });
        keys.push(key.clone());
        records.push(json!({"key": key, "name": name, "rect": rect, "pivot": pivot}));
    }
    let sequences = vec![SequenceSpec {
        name: "default".to_string(),
        frames: keys,
        fps: Some(12.0),
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    }];
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames_spec),
        sequences: Some(sequences),
    };
    apply_structure(&mut parsed, &spec, files)?;
    parsed.format_version = Some("2019.4+".to_string());
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "texture": texture.relative_path,
        "sprite_count": parsed.frame_map.frames.len(),
        "sequence_count": parsed.sequences.len(),
        "sprites": records,
        "coordinate_conversion": "Unity bottom-left sprite rects converted to top-left source rects",
    });
    Ok(parsed)
}

#[allow(dead_code)]
fn _engine_placeholder(_: Size, _: Value, _: ContentWarning) {}
