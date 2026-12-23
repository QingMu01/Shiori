//! Live2D Cubism 3/4 `model3.json` parser. The moc3 payload is validated by
//! header magic/version/declared size/body hash only and never decoded.

use std::collections::HashSet;

use serde_json::{Value, json};
use shiori_api::{ApiError, AssetClass, FileRole};

use super::{
    MAX_MODEL_EXPRESSIONS, MAX_MODEL_MOTIONS, MAX_MODEL_TEXTURES, ModelDocument, ModelScene,
    TextureBudget, build_unit, decode_texture_png, dependency_error, dependency_path, limit_error,
    parse_error, push_partial_warning, push_unit, register_dependency, resolve_dependency,
    unique_name,
};
use crate::content::{FormatDescriptor, PackageFile, ParsedContent};

#[derive(Debug, Clone)]
pub(crate) struct Live2dTextureRender {
    pub relative_path: String,
    pub role: FileRole,
    pub ordinal: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct Live2dScene {
    pub textures: Vec<Live2dTextureRender>,
    pub motion_groups: Vec<String>,
    pub motions: Vec<String>,
    pub expressions: Vec<String>,
}

#[derive(Debug, Clone)]
struct Moc3Header {
    version: u8,
    declared_size: u32,
    body_sha256: String,
}

/// Fixed synthetic moc3 header used by this build:
/// `magic[4]="MOC3" | version:u8 | flags:u8 | reserved:u16 | declared_size:u32 LE
/// | body_sha256[32] | body...`.
fn validate_moc3_header(bytes: &[u8]) -> Result<Moc3Header, ApiError> {
    if bytes.len() < 44 || !bytes.starts_with(b"MOC3") {
        return Err(parse_error(
            "invalid_moc3",
            "moc3 file is missing the `MOC3` magic or header",
        ));
    }
    let version = bytes[4];
    if !(3..=4).contains(&version) {
        return Err(parse_error(
            "invalid_moc3",
            format!("moc3 version {version} is not supported (3 or 4 required)"),
        ));
    }
    let declared_size = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if declared_size as usize != bytes.len() {
        return Err(parse_error(
            "invalid_moc3",
            "moc3 declared size does not match the file size",
        ));
    }
    let expected_body = &bytes[12..44];
    let actual_body = super::sha256_bytes(&bytes[44..]);
    let actual_bytes = hex::decode(actual_body.as_bytes()).unwrap_or_default();
    if expected_body != actual_bytes.as_slice() {
        return Err(parse_error(
            "invalid_moc3",
            "moc3 body hash does not match the header",
        ));
    }
    Ok(Moc3Header {
        version,
        declared_size,
        body_sha256: actual_body,
    })
}

fn model_version(root: &Value) -> Option<u32> {
    match root.get("Version") {
        Some(Value::Number(number)) => number.as_u64().and_then(|v| u32::try_from(v).ok()),
        Some(Value::String(text)) => text.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn expression_entries(value: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                let file = item
                    .get("File")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = item
                    .get("Name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_default();
                out.push((name, file));
            }
        }
        Value::Object(map) => {
            for (name, item) in map {
                let file = match item {
                    Value::String(text) => text.clone(),
                    Value::Object(object) => object
                        .get("File")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    _ => String::new(),
                };
                out.push((name.clone(), file));
            }
        }
        _ => {}
    }
    out
}

fn file_display_name(path: &str) -> String {
    let basename = path.rsplit('/').next().unwrap_or(path);
    basename
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| basename.to_string())
}

pub(crate) fn parse(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ModelDocument, ApiError> {
    if primary.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
        return Err(limit_error(
            "model_input_bytes",
            "Live2D model3 JSON exceeds the input size budget",
            super::MAX_MODEL_TEXT_BYTES as usize,
        ));
    }
    let text = super::utf8_text(&primary.bytes, "invalid_live2d_model", "Live2D model3 JSON")?;
    let root: Value = serde_json::from_str(text)
        .map_err(|_| parse_error("invalid_live2d_model", "Live2D model3 JSON is invalid"))?;
    if !root.is_object() {
        return Err(parse_error(
            "invalid_live2d_model",
            "Live2D model3 root must be a JSON object",
        ));
    }
    let version = model_version(&root).ok_or_else(|| {
        parse_error(
            "unsupported_live2d_version",
            "Live2D model3 Version is missing",
        )
    })?;
    if version != 3 && version != 4 {
        return Err(parse_error(
            "unsupported_live2d_version",
            format!("Live2D model version {version} is not supported (3 or 4 required)"),
        ));
    }
    let references = root
        .get("FileReferences")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            parse_error(
                "invalid_live2d_model",
                "Live2D model3 FileReferences is missing",
            )
        })?;
    let mut parsed = ParsedContent::new(
        AssetClass::Model,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    parsed.format_version = Some(version.to_string());
    parsed.subtype = Some("live2d".to_string());
    let model_name = root
        .get("Name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_string);

    // Moc3 hard dependency.
    let moc_raw = references
        .get("Moc")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            parse_error(
                "invalid_live2d_model",
                "Live2D FileReferences.Moc is missing",
            )
        })?;
    let moc_normalized = dependency_path(moc_raw)?;
    let Some(moc_file) = resolve_dependency(files, primary, moc_raw)? else {
        register_dependency(&mut parsed, "moc3", &moc_normalized, false, None);
        return Err(dependency_error(&moc_normalized, "moc3"));
    };
    if moc_file.bytes.len() as u64 > super::MAX_MODEL_BINARY_BYTES {
        return Err(limit_error(
            "model_binary_bytes",
            "moc3 file exceeds the binary size budget",
            super::MAX_MODEL_BINARY_BYTES as usize,
        ));
    }
    register_dependency(&mut parsed, "moc3", &moc_normalized, true, Some(moc_file));
    let moc_header = validate_moc3_header(&moc_file.bytes)?;

    // Textures (hard dependencies).
    let texture_entries = references
        .get("Textures")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if texture_entries.len() > MAX_MODEL_TEXTURES {
        return Err(limit_error(
            "model_textures",
            "Live2D texture count exceeds the budget",
            MAX_MODEL_TEXTURES,
        ));
    }
    if texture_entries.is_empty() {
        push_partial_warning(
            &mut parsed,
            "no_textures",
            "Live2D model3 declares no textures",
            json!({}),
        );
    }
    let mut used_texture_names = HashSet::new();
    let mut texture_names = Vec::new();
    let mut texture_files = Vec::new();
    let mut render_textures = Vec::new();
    let mut texture_budget = TextureBudget::new();
    for (index, entry) in texture_entries.iter().enumerate() {
        let raw = entry.as_str().ok_or_else(|| {
            parse_error(
                "invalid_live2d_model",
                format!("Live2D texture entry {index} must be a string path"),
            )
        })?;
        let normalized = dependency_path(raw)?;
        let Some(file) = resolve_dependency(files, primary, raw)? else {
            register_dependency(&mut parsed, "texture", &normalized, false, None);
            return Err(dependency_error(&normalized, "texture"));
        };
        register_dependency(&mut parsed, "texture", &normalized, true, Some(file));
        texture_budget.reserve_file(file)?;
        let decoded = decode_texture_png(file)?;
        let name = unique_name(
            &file_display_name(&normalized),
            &mut used_texture_names,
            "live2d_texture",
            &mut parsed,
        );
        texture_names.push(name.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "live2d_texture",
                file.role,
                file.ordinal,
                Some(file.relative_path.clone()),
                json!({
                    "kind": "live2d_texture",
                    "path": format!("/FileReferences/Textures/{index}"),
                    "index": index,
                    "file": normalized,
                }),
                format!("live2d_texture {name} {}", file.relative_path),
                json!({
                    "name": name,
                    "index": index,
                    "relative_path": file.relative_path,
                    "present": true,
                    "width": decoded.width,
                    "height": decoded.height,
                }),
            ),
        );
        texture_files.push(json!({
            "role": crate::assets::role_as_str(file.role),
            "ordinal": file.ordinal,
            "relative_path": file.relative_path,
            "present": true,
            "width": decoded.width,
            "height": decoded.height,
        }));
        render_textures.push(Live2dTextureRender {
            relative_path: file.relative_path.clone(),
            role: file.role,
            ordinal: file.ordinal,
        });
    }

    // Expressions (soft dependencies when files are missing).
    let expression_items = references
        .get("Expressions")
        .map(expression_entries)
        .unwrap_or_default();
    if expression_items.len() > MAX_MODEL_EXPRESSIONS {
        return Err(limit_error(
            "model_expressions",
            "Live2D expression count exceeds the budget",
            MAX_MODEL_EXPRESSIONS,
        ));
    }
    let mut used_expression_names = HashSet::new();
    let mut expression_names = Vec::new();
    let mut expression_render = Vec::new();
    for (index, (raw_name, file_raw)) in expression_items.iter().enumerate() {
        if file_raw.trim().is_empty() {
            return Err(parse_error(
                "invalid_live2d_model",
                format!("Live2D expression {index} is missing a File path"),
            ));
        }
        let normalized = dependency_path(file_raw)?;
        let base = if raw_name.trim().is_empty() {
            file_display_name(&normalized)
        } else {
            raw_name.clone()
        };
        let display = unique_name(
            &base,
            &mut used_expression_names,
            "live2d_expression",
            &mut parsed,
        );
        let file = resolve_dependency(files, primary, file_raw)?;
        let mut present = false;
        let (role, ordinal, relative_path) = match file {
            Some(file) => {
                present = true;
                register_dependency(&mut parsed, "expression", &normalized, true, Some(file));
                (file.role, file.ordinal, Some(file.relative_path.clone()))
            }
            None => {
                register_dependency(&mut parsed, "expression", &normalized, false, None);
                push_partial_warning(
                    &mut parsed,
                    "missing_expression_file",
                    format!(
                        "Live2D expression `{display}` file `{normalized}` is missing from the package"
                    ),
                    json!({"expression": display, "path": normalized}),
                );
                (FileRole::Primary, primary.ordinal, None)
            }
        };
        let unit_path = relative_path.clone().or_else(|| Some(normalized.clone()));
        push_unit(
            &mut parsed,
            build_unit(
                "live2d_expression",
                role,
                ordinal,
                unit_path.clone(),
                json!({
                    "kind": "live2d_expression",
                    "path": format!("/FileReferences/Expressions/{index}"),
                    "index": index,
                    "file": normalized,
                }),
                format!("live2d_expression {display}"),
                json!({
                    "name": display,
                    "raw_name": raw_name,
                    "index": index,
                    "file": normalized,
                    "present": present,
                }),
            ),
        );
        expression_names.push(display.clone());
        expression_render.push(display);
    }

    // Motions grouped by motion group.
    let motion_groups_value = references.get("Motions").and_then(Value::as_object);
    let mut total_motions = 0usize;
    if let Some(groups) = motion_groups_value {
        for (_, entries) in groups {
            total_motions += entries.as_array().map(Vec::len).unwrap_or(0);
        }
    }
    if total_motions > MAX_MODEL_MOTIONS {
        return Err(limit_error(
            "model_motions",
            "Live2D motion count exceeds the budget",
            MAX_MODEL_MOTIONS,
        ));
    }
    let mut used_motion_names = HashSet::new();
    let mut motion_group_names = Vec::new();
    let mut motion_names = Vec::new();
    let mut action_names = Vec::new();
    let mut motion_render = Vec::new();
    if let Some(groups) = motion_groups_value {
        for (group_index, (group, entries)) in groups.iter().enumerate() {
            let group_name = group.clone();
            motion_group_names.push(group_name.clone());
            let Some(entries) = entries.as_array() else {
                return Err(parse_error(
                    "invalid_live2d_model",
                    format!("Live2D motion group `{group_name}` must be an array"),
                ));
            };
            for (motion_index, entry) in entries.iter().enumerate() {
                let (file_raw, raw_name) = match entry {
                    Value::String(text) => (text.as_str(), String::new()),
                    Value::Object(object) => (
                        object.get("File").and_then(Value::as_str).unwrap_or(""),
                        object
                            .get("Name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    ),
                    _ => {
                        return Err(parse_error(
                            "invalid_live2d_model",
                            format!("Live2D motion {group_name}[{motion_index}] is invalid"),
                        ));
                    }
                };
                if file_raw.trim().is_empty() {
                    return Err(parse_error(
                        "invalid_live2d_model",
                        format!("Live2D motion {group_name}[{motion_index}] is missing File"),
                    ));
                }
                let normalized = dependency_path(file_raw)?;
                let base = if raw_name.trim().is_empty() {
                    file_display_name(&normalized)
                } else {
                    raw_name.clone()
                };
                let display =
                    unique_name(&base, &mut used_motion_names, "live2d_motion", &mut parsed);
                let file = resolve_dependency(files, primary, file_raw)?;
                let mut present = false;
                let (role, ordinal, relative_path) = match file {
                    Some(file) => {
                        present = true;
                        register_dependency(&mut parsed, "motion", &normalized, true, Some(file));
                        (file.role, file.ordinal, Some(file.relative_path.clone()))
                    }
                    None => {
                        register_dependency(&mut parsed, "motion", &normalized, false, None);
                        push_partial_warning(
                            &mut parsed,
                            "missing_motion_file",
                            format!(
                                "Live2D motion `{display}` file `{normalized}` is missing from the package"
                            ),
                            json!({"group": group_name, "motion": display, "path": normalized}),
                        );
                        (FileRole::Primary, primary.ordinal, None)
                    }
                };
                let unit_path = relative_path.clone().or_else(|| Some(normalized.clone()));
                push_unit(
                    &mut parsed,
                    build_unit(
                        "live2d_motion",
                        role,
                        ordinal,
                        unit_path,
                        json!({
                            "kind": "live2d_motion",
                            "path": format!("/FileReferences/Motions/{group_index}/{motion_index}"),
                            "group_index": group_index,
                            "index": motion_index,
                            "group": group_name,
                            "file": normalized,
                        }),
                        format!("live2d_motion {group_name} {base}"),
                        json!({
                            "group": group_name,
                            "name": display,
                            "raw_name": base,
                            "index": motion_index,
                            "file": normalized,
                            "present": present,
                        }),
                    ),
                );
                motion_names.push(display.clone());
                action_names.push(display.clone());
                motion_render.push(display);
            }
        }
    }

    // Optional referenced documents: report presence as soft dependencies.
    for (key, kind) in [
        ("Physics", "physics"),
        ("Pose", "pose"),
        ("DisplayInfo", "display_info"),
    ] {
        let Some(raw) = references.get(key).and_then(Value::as_str) else {
            continue;
        };
        let normalized = dependency_path(raw)?;
        match resolve_dependency(files, primary, raw)? {
            Some(file) => {
                register_dependency(&mut parsed, kind, &normalized, true, Some(file));
            }
            None => {
                register_dependency(&mut parsed, kind, &normalized, false, None);
                push_partial_warning(
                    &mut parsed,
                    "missing_optional_dependency",
                    format!("Live2D {kind} file `{normalized}` is missing from the package"),
                    json!({"kind": kind, "path": normalized}),
                );
            }
        }
    }

    parsed.statistics = json!({
        "family": "live2d",
        "format": "live2d_model3",
        "format_version": version.to_string(),
        "model_name": model_name,
        "moc_file": moc_normalized,
        "moc_version": moc_header.version,
        "moc_declared_size": moc_header.declared_size,
        "moc_sha256": moc_file.sha256,
        "moc_body_sha256": moc_header.body_sha256,
        "texture_count": render_textures.len(),
        "expression_count": expression_names.len(),
        "motion_group_count": motion_group_names.len(),
        "motion_count": motion_names.len(),
        "texture_names": texture_names,
        "expression_names": expression_names,
        "motion_group_names": motion_group_names,
        "motion_names": motion_names,
        "action_names": action_names,
        "material_names": [],
        "skin_names": [],
        "texture_files": texture_files,
    });
    parsed.limitations = vec![
        "moc3 payload is validated by header magic/version/declared size/body hash and is not decoded".to_string(),
        "Live2D preview renders a texture sheet with motion/expression metadata; moc3 pose deformation is not applied".to_string(),
    ];
    let scene = Live2dScene {
        textures: render_textures,
        motion_groups: motion_group_names,
        motions: motion_render,
        expressions: expression_render,
    };
    Ok(ModelDocument {
        content: parsed,
        scene: ModelScene::Live2d(scene),
    })
}
