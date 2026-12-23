//! Spine 3.8/4.x skeleton JSON + atlas package parser and collage scene.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use shiori_api::{ApiError, AssetClass, FileRole, Rect, Size};

use super::{
    MAX_MODEL_ANIMATIONS, MAX_MODEL_ATLAS_REGIONS, MAX_MODEL_ATTACHMENTS, MAX_MODEL_BONES,
    MAX_MODEL_SKINS, MAX_MODEL_SLOTS, ModelDocument, ModelScene, TextureBudget, build_unit,
    decode_texture_png, dependency_error, dependency_path, limit_error, parse_error,
    push_partial_warning, push_unit, register_dependency, resolve_dependency, unique_name,
};
use crate::content::atlas::parse_spine_atlas_data;
use crate::content::{FormatDescriptor, PackageFile, ParsedContent};

#[derive(Debug, Clone)]
pub(crate) struct SpineRegionRender {
    pub key: String,
    pub page_relative_path: String,
    pub page_role: FileRole,
    pub page_ordinal: u32,
    pub rect: Rect,
    pub rotated: bool,
    pub trim: Option<Rect>,
    pub source_size: Option<Size>,
    pub valid: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SpineAttachmentRender {
    pub slot: String,
    pub attachment: String,
    pub region: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct SpineSkinRender {
    pub name: String,
    pub attachments: Vec<SpineAttachmentRender>,
}

#[derive(Debug, Clone)]
pub(crate) struct SpineScene {
    pub skins: Vec<SpineSkinRender>,
    pub regions: Vec<SpineRegionRender>,
    pub animations: Vec<String>,
}

fn valid_spine_version(version: &str) -> bool {
    version.starts_with("3.8") || version.starts_with("4.")
}

fn file_stem(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map(|(stem, _)| stem.to_string())
}

struct PageRender {
    name: String,
    relative_path: String,
    role: FileRole,
    ordinal: u32,
    width: u32,
    height: u32,
}

pub(crate) fn parse(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ModelDocument, ApiError> {
    if primary.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
        return Err(limit_error(
            "model_input_bytes",
            "Spine skeleton JSON exceeds the input size budget",
            super::MAX_MODEL_TEXT_BYTES as usize,
        ));
    }
    let text = super::utf8_text(
        &primary.bytes,
        "invalid_spine_skeleton",
        "Spine skeleton JSON",
    )?;
    let root: Value = serde_json::from_str(text)
        .map_err(|_| parse_error("invalid_spine_skeleton", "Spine skeleton JSON is invalid"))?;
    if !root.is_object() {
        return Err(parse_error(
            "invalid_spine_skeleton",
            "Spine skeleton root must be a JSON object",
        ));
    }
    let skeleton = root
        .get("skeleton")
        .and_then(Value::as_object)
        .ok_or_else(|| parse_error("invalid_spine_skeleton", "Spine skeleton object is missing"))?;
    let version_raw = skeleton
        .get("spine")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            parse_error(
                "invalid_spine_skeleton",
                "Spine skeleton version is missing",
            )
        })?;
    if !valid_spine_version(version_raw) {
        return Err(parse_error(
            "unsupported_spine_version",
            format!(
                "Spine skeleton version `{version_raw}` is not supported (3.8 or 4.x required)"
            ),
        ));
    }
    let mut parsed = ParsedContent::new(
        AssetClass::Model,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    parsed.format_version = Some(version_raw.to_string());
    parsed.subtype = Some("spine".to_string());
    let skeleton_hash = skeleton
        .get("hash")
        .and_then(Value::as_str)
        .map(str::to_string);

    // Locate the atlas dependency (prefer the same stem as the skeleton).
    let mut atlas_candidates: Vec<&PackageFile> = files
        .iter()
        .filter(|file| {
            file.role == FileRole::AtlasMetadata
                || file.relative_path.to_ascii_lowercase().ends_with(".atlas")
        })
        .collect();
    atlas_candidates.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    let primary_stem = file_stem(&primary.relative_path);
    let atlas_file = atlas_candidates
        .iter()
        .find(|file| primary_stem.is_some() && file_stem(&file.relative_path) == primary_stem)
        .copied()
        .or_else(|| atlas_candidates.first().copied());
    let Some(atlas_file) = atlas_file else {
        let error = dependency_error("atlas", "atlas");
        return Err(error);
    };
    if atlas_candidates.len() > 1 {
        parsed.warnings.push(super::warning_with(
            "multiple_atlas_files",
            format!(
                "package contains {} Spine atlas files; using `{}`",
                atlas_candidates.len(),
                atlas_file.relative_path
            ),
            json!({"selected": atlas_file.relative_path}),
        ));
    }
    register_dependency(
        &mut parsed,
        "atlas",
        &atlas_file.relative_path,
        true,
        Some(atlas_file),
    );
    if atlas_file.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
        return Err(limit_error(
            "model_input_bytes",
            "Spine atlas description exceeds the input size budget",
            super::MAX_MODEL_TEXT_BYTES as usize,
        ));
    }
    let atlas_text = super::utf8_text(
        &atlas_file.bytes,
        "invalid_atlas",
        "Spine atlas description",
    )?;
    let atlas = parse_spine_atlas_data(atlas_file, atlas_text)?;
    if atlas.regions.len() > MAX_MODEL_ATLAS_REGIONS {
        return Err(limit_error(
            "model_atlas_regions",
            "Spine atlas region count exceeds the budget",
            MAX_MODEL_ATLAS_REGIONS,
        ));
    }
    let mut pages: Vec<PageRender> = Vec::with_capacity(atlas.pages.len());
    let mut texture_budget = TextureBudget::new();
    for page in &atlas.pages {
        let normalized = dependency_path(&page.name)?;
        let Some(file) = resolve_dependency(files, atlas_file, &page.name)? else {
            register_dependency(&mut parsed, "texture", &normalized, false, None);
            return Err(dependency_error(&normalized, "texture"));
        };
        register_dependency(&mut parsed, "texture", &normalized, true, Some(file));
        texture_budget.reserve_file(file)?;
        let decoded = decode_texture_png(file)?;
        if let Some((expected_w, expected_h)) = page.size
            && (decoded.width != expected_w || decoded.height != expected_h)
        {
            push_partial_warning(
                &mut parsed,
                "texture_size_mismatch",
                format!(
                    "Spine atlas page `{}` size {}x{} differs from header {expected_w}x{expected_h}",
                    file.relative_path, decoded.width, decoded.height
                ),
                json!({
                    "page": file.relative_path,
                    "actual": {"width": decoded.width, "height": decoded.height},
                    "declared": {"width": expected_w, "height": expected_h},
                }),
            );
        }
        pages.push(PageRender {
            name: page.name.clone(),
            relative_path: file.relative_path.clone(),
            role: file.role,
            ordinal: file.ordinal,
            width: decoded.width,
            height: decoded.height,
        });
    }

    // Regions: unique keys (`#2` suffix for duplicate names, same convention
    // as `spine_atlas` frame packages) and a base-name fallback map.
    let mut region_keys = HashSet::new();
    let mut regions: Vec<SpineRegionRender> = Vec::with_capacity(atlas.regions.len());
    let mut region_by_key: HashMap<String, usize> = HashMap::new();
    let mut region_base: HashMap<String, usize> = HashMap::new();
    for region in &atlas.regions {
        let Some(page) = pages.get(region.page_index) else {
            return Err(parse_error(
                "invalid_atlas",
                "Spine atlas region references an unknown page",
            ));
        };
        let base = region.name.trim();
        let base = if base.is_empty() {
            "region".to_string()
        } else {
            base.to_string()
        };
        let key = super::unique_name(&base, &mut region_keys, "atlas_region", &mut parsed);
        if key != base {
            parsed.warnings.push(super::warning_with(
                "duplicate_region_name",
                format!("duplicate Spine atlas region `{base}` disambiguated as `{key}`"),
                json!({"region": base, "region_key": key}),
            ));
        }
        let rect = Rect {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
        };
        let out_of_bounds = rect.x as u64 + rect.width as u64 > page.width as u64
            || rect.y as u64 + rect.height as u64 > page.height as u64;
        if out_of_bounds {
            push_partial_warning(
                &mut parsed,
                "atlas_region_out_of_bounds",
                format!(
                    "Spine atlas region `{key}` rectangle {}x{}+{}+{} exceeds page `{}` size {}x{}",
                    rect.width,
                    rect.height,
                    rect.x,
                    rect.y,
                    page.relative_path,
                    page.width,
                    page.height
                ),
                json!({
                    "region": key,
                    "page": page.relative_path,
                    "rect": {"x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height},
                    "page_size": {"width": page.width, "height": page.height},
                }),
            );
        }
        let index = regions.len();
        if !out_of_bounds {
            region_by_key.insert(key.clone(), index);
            region_base.entry(base).or_insert(index);
        }
        regions.push(SpineRegionRender {
            key,
            page_relative_path: page.relative_path.clone(),
            page_role: page.role,
            page_ordinal: page.ordinal,
            rect,
            rotated: region.rotated,
            trim: region.trim,
            source_size: region.source_size,
            valid: !out_of_bounds,
        });
    }

    // Bones.
    let bone_entries = root
        .get("bones")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if bone_entries.is_empty() {
        return Err(parse_error(
            "invalid_spine_skeleton",
            "Spine skeleton must contain at least one bone",
        ));
    }
    if bone_entries.len() > MAX_MODEL_BONES {
        return Err(limit_error(
            "model_bones",
            "Spine bone count exceeds the budget",
            MAX_MODEL_BONES,
        ));
    }
    let mut used_bone_names = HashSet::new();
    let mut bone_display: Vec<String> = Vec::with_capacity(bone_entries.len());
    let mut bone_map: HashMap<String, usize> = HashMap::new();
    for (index, bone) in bone_entries.iter().enumerate() {
        let raw = bone
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("bone-{index}"));
        let display = unique_name(&raw, &mut used_bone_names, "spine_bone", &mut parsed);
        bone_map.entry(raw.clone()).or_insert(index);
        bone_display.push(display.clone());
        let parent = bone.get("parent").and_then(Value::as_str);
        push_unit(
            &mut parsed,
            build_unit(
                "spine_bone",
                FileRole::Primary,
                primary.ordinal,
                Some(primary.relative_path.clone()),
                json!({
                    "kind": "spine_bone",
                    "path": format!("/bones/{index}"),
                    "index": index
                }),
                format!("spine_bone {display}"),
                json!({
                    "name": display,
                    "raw_name": raw,
                    "index": index,
                    "parent": parent,
                    "x": bone.get("x"),
                    "y": bone.get("y"),
                    "rotation": bone.get("rotation"),
                    "length": bone.get("length"),
                }),
            ),
        );
    }
    let mut bone_parents: Vec<Option<usize>> = vec![None; bone_entries.len()];
    for (index, bone) in bone_entries.iter().enumerate() {
        if let Some(parent) = bone.get("parent").and_then(Value::as_str) {
            let Some(parent_index) = bone_map.get(parent).copied() else {
                return Err(parse_error(
                    "invalid_spine_skeleton",
                    format!("bone {index} references an unknown parent bone `{parent}`"),
                ));
            };
            let raw_name = bone.get("name").and_then(Value::as_str).unwrap_or("");
            if parent == raw_name || parent_index == index {
                return Err(parse_error(
                    "invalid_spine_skeleton",
                    format!("bone {index} cannot be its own parent"),
                ));
            }
            bone_parents[index] = Some(parent_index);
        }
    }
    let mut visit_state = vec![0u8; bone_entries.len()];
    for start in 0..bone_entries.len() {
        if visit_state[start] == 2 {
            continue;
        }
        let mut chain = Vec::new();
        let mut current = Some(start);
        while let Some(index) = current {
            if visit_state[index] == 1 {
                let name = bone_entries
                    .get(index)
                    .and_then(|bone| bone.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return Err(parse_error(
                    "invalid_spine_skeleton",
                    format!("bone {index} (`{name}`) is part of a parent cycle"),
                ));
            }
            if visit_state[index] == 2 {
                break;
            }
            visit_state[index] = 1;
            chain.push(index);
            current = bone_parents[index];
        }
        for index in chain {
            visit_state[index] = 2;
        }
    }

    // Slots.
    let slot_entries = root
        .get("slots")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if slot_entries.len() > MAX_MODEL_SLOTS {
        return Err(limit_error(
            "model_slots",
            "Spine slot count exceeds the budget",
            MAX_MODEL_SLOTS,
        ));
    }
    let mut slot_map: HashMap<String, usize> = HashMap::new();
    let mut slot_display: Vec<String> = Vec::with_capacity(slot_entries.len());
    let mut used_slot_names = HashSet::new();
    for (index, slot) in slot_entries.iter().enumerate() {
        let raw = slot
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("slot-{index}"));
        let bone_raw = slot.get("bone").and_then(Value::as_str).unwrap_or("");
        if !bone_map.contains_key(bone_raw) {
            return Err(parse_error(
                "invalid_spine_skeleton",
                format!("slot {index} references an unknown bone `{bone_raw}`"),
            ));
        }
        let display = unique_name(&raw, &mut used_slot_names, "spine_slot", &mut parsed);
        slot_map.entry(raw.clone()).or_insert(index);
        slot_display.push(display.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "spine_slot",
                FileRole::Primary,
                primary.ordinal,
                Some(primary.relative_path.clone()),
                json!({
                    "kind": "spine_slot",
                    "path": format!("/slots/{index}"),
                    "index": index
                }),
                format!("spine_slot {display}"),
                json!({
                    "name": display,
                    "raw_name": raw,
                    "index": index,
                    "bone": bone_raw,
                    "attachment": slot.get("attachment"),
                }),
            ),
        );
    }

    let mut degraded = false;
    let mut degraded_warned = false;
    let warn_degraded = |parsed: &mut ParsedContent,
                         degraded: &mut bool,
                         warned: &mut bool,
                         code: &str,
                         message: String| {
        *degraded = true;
        if !*warned {
            *warned = true;
            push_partial_warning(parsed, code, message, json!({}));
        }
    };
    for key in ["ik", "transform", "path", "physics", "constraints"] {
        if root
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
        {
            warn_degraded(
                &mut parsed,
                &mut degraded,
                &mut degraded_warned,
                "spine_constraint_degraded",
                "Spine constraints are not evaluated by the built-in collage renderer".to_string(),
            );
        }
    }

    // Skins: accept 4.x array or 3.8 map form.
    struct RawSkin {
        name: String,
        attachments: serde_json::Map<String, Value>,
    }
    let mut raw_skins: Vec<RawSkin> = Vec::new();
    match root.get("skins") {
        Some(Value::Array(items)) => {
            if items.len() > MAX_MODEL_SKINS {
                return Err(limit_error(
                    "model_skins",
                    "Spine skin count exceeds the budget",
                    MAX_MODEL_SKINS,
                ));
            }
            for (index, skin) in items.iter().enumerate() {
                let name = skin
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if index == 0 {
                            "default".to_string()
                        } else {
                            format!("skin-{index}")
                        }
                    });
                let attachments = skin
                    .get("attachments")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                raw_skins.push(RawSkin { name, attachments });
            }
        }
        Some(Value::Object(map)) => {
            if map.len() > MAX_MODEL_SKINS {
                return Err(limit_error(
                    "model_skins",
                    "Spine skin count exceeds the budget",
                    MAX_MODEL_SKINS,
                ));
            }
            for (name, attachments) in map {
                let attachments = attachments.as_object().cloned().unwrap_or_default();
                raw_skins.push(RawSkin {
                    name: name.clone(),
                    attachments,
                });
            }
        }
        _ => {
            push_partial_warning(
                &mut parsed,
                "missing_spine_skins",
                "Spine skeleton has no skins; preview collage is empty",
                json!({}),
            );
        }
    }
    let mut skins: Vec<SpineSkinRender> = Vec::with_capacity(raw_skins.len());
    let mut used_skin_names = HashSet::new();
    let mut skin_names: Vec<String> = Vec::new();
    let mut attachment_count = 0usize;
    for (skin_index, skin) in raw_skins.iter().enumerate() {
        let display = unique_name(&skin.name, &mut used_skin_names, "spine_skin", &mut parsed);
        skin_names.push(display.clone());
        let mut skin_attachments_render = Vec::new();
        let mut used_attachment_names = HashSet::new();
        let mut slot_count = 0usize;
        for (slot_name, slot_attachments) in &skin.attachments {
            let Some(slot_index) = slot_map.get(slot_name).copied() else {
                push_partial_warning(
                    &mut parsed,
                    "unknown_skin_slot",
                    format!("skin `{display}` references unknown slot `{slot_name}`"),
                    json!({"skin": display, "slot": slot_name}),
                );
                continue;
            };
            slot_count += 1;
            let Some(attachment_map) = slot_attachments.as_object() else {
                continue;
            };
            for (attachment_name, attachment_value) in attachment_map {
                if attachment_count >= MAX_MODEL_ATTACHMENTS {
                    return Err(limit_error(
                        "model_attachments",
                        "Spine attachment count exceeds the budget",
                        MAX_MODEL_ATTACHMENTS,
                    ));
                }
                attachment_count += 1;
                let attachment_display = unique_name(
                    attachment_name,
                    &mut used_attachment_names,
                    "spine_attachment",
                    &mut parsed,
                );
                let kind = attachment_value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("region");
                let region_name = attachment_value
                    .get("path")
                    .and_then(Value::as_str)
                    .or_else(|| attachment_value.get("name").and_then(Value::as_str))
                    .unwrap_or(attachment_name);
                let supports_region = matches!(kind, "region" | "mesh" | "linkedmesh" | "path");
                if matches!(kind, "mesh" | "linkedmesh") {
                    warn_degraded(
                        &mut parsed,
                        &mut degraded,
                        &mut degraded_warned,
                        "spine_mesh_deform_degraded",
                        "Spine mesh deform attachments are rendered as static atlas region collages"
                            .to_string(),
                    );
                }
                let mut region_index = None;
                if supports_region {
                    if let Some(index) = region_by_key.get(region_name).copied() {
                        region_index = Some(index);
                    } else if let Some(index) = region_base.get(region_name).copied() {
                        region_index = Some(index);
                        parsed.warnings.push(super::warning_with(
                            "ambiguous_atlas_region",
                            format!(
                                "attachment `{attachment_name}` references duplicate atlas region `{region_name}`; using the first region"
                            ),
                            json!({"region": region_name}),
                        ));
                    } else {
                        push_partial_warning(
                            &mut parsed,
                            "missing_atlas_region",
                            format!(
                                "attachment `{attachment_name}` references atlas region `{region_name}` that does not exist"
                            ),
                            json!({
                                "skin": display,
                                "slot": slot_name,
                                "attachment": attachment_name,
                                "region": region_name,
                            }),
                        );
                    }
                }
                let region_meta = region_index
                    .and_then(|index| regions.get(index))
                    .map(|region| {
                        json!({
                            "region_key": region.key,
                            "page": region.page_relative_path,
                            "texture_role": crate::assets::role_as_str(region.page_role),
                        })
                    })
                    .unwrap_or(Value::Null);
                let attachment_index = skin_attachments_render.len();
                push_unit(
                    &mut parsed,
                    build_unit(
                        "spine_attachment",
                        FileRole::Primary,
                        primary.ordinal,
                        Some(primary.relative_path.clone()),
                        json!({
                            "kind": "spine_attachment",
                            "path": format!(
                                "/skins/{skin_index}/slots/{slot_index}/attachments/{attachment_index}"
                            ),
                            "skin_index": skin_index,
                            "slot_index": slot_index,
                            "attachment_index": attachment_index,
                        }),
                        format!(
                            "spine_attachment {display} {slot_name} {attachment_display} {region_name}"
                        ),
                        json!({
                            "skin": display,
                            "slot": slot_name,
                            "attachment": attachment_display,
                            "raw_name": attachment_name,
                            "type": kind,
                            "region": region_name,
                            "region_present": region_index.is_some(),
                            "texture": region_meta,
                            "slot_index": slot_index,
                        }),
                    ),
                );
                skin_attachments_render.push(SpineAttachmentRender {
                    slot: slot_display
                        .get(slot_index)
                        .cloned()
                        .unwrap_or_else(|| slot_name.clone()),
                    attachment: attachment_display,
                    region: region_index,
                });
            }
        }
        push_unit(
            &mut parsed,
            build_unit(
                "spine_skin",
                FileRole::Primary,
                primary.ordinal,
                Some(primary.relative_path.clone()),
                json!({
                    "kind": "spine_skin",
                    "path": format!("/skins/{skin_index}"),
                    "index": skin_index
                }),
                format!("spine_skin {display}"),
                json!({
                    "name": display,
                    "raw_name": skin.name,
                    "index": skin_index,
                    "slot_count": slot_count,
                    "attachment_count": skin_attachments_render.len(),
                }),
            ),
        );
        skins.push(SpineSkinRender {
            name: display,
            attachments: skin_attachments_render,
        });
    }

    // Animations.
    let animation_entries = root
        .get("animations")
        .and_then(Value::as_object)
        .map(|map| map.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    if animation_entries.len() > MAX_MODEL_ANIMATIONS {
        return Err(limit_error(
            "model_animations",
            "Spine animation count exceeds the budget",
            MAX_MODEL_ANIMATIONS,
        ));
    }
    let mut used_animation_names = HashSet::new();
    let mut animation_names = Vec::new();
    let mut animation_render = Vec::new();
    for (index, (name, value)) in animation_entries.iter().enumerate() {
        let display = unique_name(
            name,
            &mut used_animation_names,
            "spine_animation",
            &mut parsed,
        );
        animation_names.push(display.clone());
        animation_render.push(display.clone());
        let mut section_counts = serde_json::Map::new();
        let mut timeline_count = 0usize;
        if let Some(object) = value.as_object() {
            for (section, section_value) in object {
                if section == "deform" {
                    warn_degraded(
                        &mut parsed,
                        &mut degraded,
                        &mut degraded_warned,
                        "spine_mesh_deform_degraded",
                        "Spine deform timelines are not evaluated by the built-in collage renderer"
                            .to_string(),
                    );
                }
                if matches!(section.as_str(), "ik" | "transform" | "path" | "deform") {
                    warn_degraded(
                        &mut parsed,
                        &mut degraded,
                        &mut degraded_warned,
                        "spine_constraint_degraded",
                        "Spine constraint timelines are not evaluated by the built-in collage renderer"
                            .to_string(),
                    );
                }
                let count = section_value
                    .as_object()
                    .map(|map| map.len())
                    .or_else(|| section_value.as_array().map(Vec::len))
                    .unwrap_or(0);
                timeline_count += count;
                section_counts.insert(section.clone(), json!(count));
            }
        }
        push_unit(
            &mut parsed,
            build_unit(
                "spine_animation",
                FileRole::Primary,
                primary.ordinal,
                Some(primary.relative_path.clone()),
                json!({
                    "kind": "spine_animation",
                    "path": format!("/animations/{index}"),
                    "index": index,
                    "name": name,
                }),
                format!("spine_animation {display}"),
                json!({
                    "name": display,
                    "raw_name": name,
                    "index": index,
                    "timeline_count": timeline_count,
                    "sections": section_counts,
                }),
            ),
        );
    }

    let mut texture_files = Vec::new();
    for page in &pages {
        texture_files.push(json!({
            "role": crate::assets::role_as_str(page.role),
            "ordinal": page.ordinal,
            "relative_path": page.relative_path,
            "present": true,
            "width": page.width,
            "height": page.height,
        }));
    }
    parsed.statistics = json!({
        "family": "spine",
        "format": "spine_skeleton",
        "format_version": version_raw,
        "skeleton_hash": skeleton_hash,
        "atlas_file": atlas_file.relative_path,
        "bone_count": bone_entries.len(),
        "slot_count": slot_entries.len(),
        "skin_count": skins.len(),
        "attachment_count": attachment_count,
        "animation_count": animation_render.len(),
        "atlas_page_count": pages.len(),
        "region_count": regions.len(),
        "texture_count": pages.len(),
        "constraints_degraded": degraded,
        "bone_names": bone_display,
        "slot_names": slot_display,
        "skin_names": skin_names,
        "action_names": animation_names,
        "material_names": [],
        "expression_names": [],
        "motion_group_names": [],
        "texture_files": texture_files,
        "pages": pages.iter().map(|page| json!({
            "name": page.name,
            "relative_path": page.relative_path,
            "width": page.width,
            "height": page.height,
        })).collect::<Vec<_>>(),
    });
    parsed.limitations = vec![
        "Spine preview uses an atlas region collage per skin; IK, constraints and mesh deform are not simulated".to_string(),
        "atlas description and page textures are hard dependencies; missing regions are soft warnings".to_string(),
    ];
    let scene = SpineScene {
        skins,
        regions,
        animations: animation_render,
    };
    Ok(ModelDocument {
        content: parsed,
        scene: ModelScene::Spine(scene),
    })
}
