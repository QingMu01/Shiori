//! Built-in deterministic model preview renderers:
//! `shiori-model-raster@1`, `shiori-spine-collage@1`,
//! `shiori-live2d-sheet@1` and the always-available fallback
//! `shiori-texture-thumb@1`.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentParseState, ErrorCode, FileRole, ModelPreviewMeta,
    ModelPreviewSelector, ModelRenderState, PreviewBackground, PreviewFrame, PreviewKind,
    PreviewManifest, ProcessorRef, Rect, Size,
};

use super::gltf::GltfScene;
use super::live2d::Live2dScene;
use super::obj::ObjScene;
use super::spine::SpineScene;
use super::{
    MAX_MODEL_PREVIEW_FRAMES, MAX_MODEL_RENDER_CELL, ModelDocument, ModelScene, TextureBudget,
    decode_texture_png, parse_model_document,
};
use crate::assets::VersionRow;
use crate::content::{PackageFile, detect_format, format_descriptor, package_files_for_version};
use crate::preview::{preview_id_from_key, write_preview_cache};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub(crate) const RENDERER_RASTER_ID: &str = "shiori-model-raster";
pub(crate) const RENDERER_SPINE_ID: &str = "shiori-spine-collage";
pub(crate) const RENDERER_LIVE2D_ID: &str = "shiori-live2d-sheet";
pub(crate) const RENDERER_TEXTURE_ID: &str = "shiori-texture-thumb";
pub(crate) const RENDERER_VERSION: &str = "1";

pub(crate) fn renderer_disabled() -> bool {
    std::env::var("SHIORI_DISABLE_MODEL_RENDERER")
        .ok()
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn forced_render_failure() -> bool {
    crate::process::fault::model_render_failure()
}

pub(crate) fn primary_renderer_for_family(family: &str) -> Option<ProcessorRef> {
    let id = match family {
        "3d" => RENDERER_RASTER_ID,
        "spine" => RENDERER_SPINE_ID,
        "live2d" => RENDERER_LIVE2D_ID,
        _ => return None,
    };
    Some(ProcessorRef {
        id: id.to_string(),
        version: RENDERER_VERSION.to_string(),
    })
}

pub(crate) fn texture_renderer() -> ProcessorRef {
    ProcessorRef {
        id: RENDERER_TEXTURE_ID.to_string(),
        version: RENDERER_VERSION.to_string(),
    }
}

pub(crate) fn format_family(format_id: &str) -> &'static str {
    super::family_for_format_id(format_id)
}

pub(crate) fn render_state_from_profile(
    format_id: &str,
    parse_state: ContentParseState,
    statistics: &Value,
) -> ModelRenderState {
    let family = format_family(format_id);
    let primary = primary_renderer_for_family(family);
    let has_textures = match statistics.get("texture_files").and_then(Value::as_array) {
        Some(items) => items.iter().any(|item| {
            item.get("present").and_then(Value::as_bool).unwrap_or(true)
                && item.get("width").and_then(Value::as_u64).is_some()
                && item.get("height").and_then(Value::as_u64).is_some()
        }),
        None => {
            statistics
                .get("texture_count")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
        }
    };
    let has_geometry = match family {
        "3d" => {
            statistics
                .get("triangle_count")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
        }
        "spine" => {
            statistics
                .get("attachment_count")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
                && statistics
                    .get("region_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    > 0
        }
        "live2d" => {
            statistics
                .get("texture_count")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                > 0
        }
        _ => false,
    };
    if parse_state == ContentParseState::Unsupported || primary.is_none() {
        return ModelRenderState {
            available: false,
            state: "unsupported".to_string(),
            renderer: primary,
            reason: Some("unsupported_format".to_string()),
            fallback: has_textures.then_some(RENDERER_TEXTURE_ID.to_string()),
        };
    }
    if renderer_disabled() {
        return ModelRenderState {
            available: false,
            state: if has_textures {
                "partial"
            } else {
                "unsupported"
            }
            .to_string(),
            renderer: primary,
            reason: Some("renderer_disabled".to_string()),
            fallback: has_textures.then_some(RENDERER_TEXTURE_ID.to_string()),
        };
    }
    if !has_geometry {
        return ModelRenderState {
            available: true,
            state: if has_textures {
                "partial"
            } else {
                "unsupported"
            }
            .to_string(),
            renderer: primary,
            reason: Some("no_renderable_geometry".to_string()),
            fallback: has_textures.then_some(RENDERER_TEXTURE_ID.to_string()),
        };
    }
    ModelRenderState {
        available: true,
        state: if parse_state == ContentParseState::Partial {
            "partial".to_string()
        } else {
            "ready".to_string()
        },
        renderer: primary,
        reason: if parse_state == ContentParseState::Partial {
            Some("partial_content".to_string())
        } else {
            None
        },
        fallback: None,
    }
}

pub(crate) fn model_summary_from_profile(
    format_id: &str,
    format_version: Option<String>,
    statistics: &Value,
    dependencies: Vec<shiori_api::ContentDependency>,
    parse_state: ContentParseState,
) -> shiori_api::ContentModelSummary {
    let family = statistics
        .get("family")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format_family(format_id).to_string());
    let render_state = render_state_from_profile(format_id, parse_state, statistics);
    let textures = statistics
        .get("texture_files")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let present = item
                        .get("present")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let role = item
                        .get("role")
                        .and_then(Value::as_str)
                        .and_then(crate::assets::parse_role)
                        .unwrap_or(FileRole::Texture);
                    shiori_api::ContentModelTextureView {
                        file_role: role,
                        ordinal: item.get("ordinal").and_then(Value::as_u64).unwrap_or(0) as u32,
                        relative_path: item
                            .get("relative_path")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        present,
                        width: item.get("width").and_then(Value::as_u64).map(|v| v as u32),
                        height: item.get("height").and_then(Value::as_u64).map(|v| v as u32),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let renderable = render_state.available
        && parse_state != ContentParseState::Unsupported
        && !render_state
            .reason
            .as_deref()
            .is_some_and(|reason| reason == "no_renderable_geometry");
    shiori_api::ContentModelSummary {
        family,
        format_id: format_id.to_string(),
        format_version,
        statistics: statistics.clone(),
        dependencies,
        materials: super::strings_from_statistics(statistics, "material_names"),
        actions: super::strings_from_statistics(statistics, "action_names"),
        skins: super::strings_from_statistics(statistics, "skin_names"),
        expressions: super::strings_from_statistics(statistics, "expression_names"),
        motion_groups: super::strings_from_statistics(statistics, "motion_group_names"),
        textures,
        readable: true,
        renderable,
        render_state,
    }
}

#[derive(Debug, Clone)]
struct NormalizedSelector {
    views: Vec<String>,
    skin: Option<String>,
    animation: Option<String>,
    expression: Option<String>,
    sample_ms: Option<u64>,
    background: PreviewBackground,
    width: u32,
    height: u32,
    columns: u32,
}

fn selector_json(selector: &NormalizedSelector) -> Value {
    json!({
        "views": selector.views,
        "skin": selector.skin,
        "animation": selector.animation,
        "expression": selector.expression,
        "sample_ms": selector.sample_ms,
        "background": crate::preview::background_as_str(selector.background),
        "width": selector.width,
        "height": selector.height,
        "columns": selector.columns,
    })
}

fn selector_struct(selector: &NormalizedSelector) -> ModelPreviewSelector {
    ModelPreviewSelector {
        views: if selector.views.is_empty() {
            None
        } else {
            Some(selector.views.clone())
        },
        skin: selector.skin.clone(),
        animation: selector.animation.clone(),
        expression: selector.expression.clone(),
        sample_ms: selector.sample_ms,
        background: Some(selector.background),
        width: Some(selector.width),
        height: Some(selector.height),
        columns: Some(selector.columns),
    }
}

fn invalid_selector(field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, "invalid model preview selector")
        .with_detail("field", field.to_string())
        .with_detail("reason", reason.to_string())
}

fn validate_scene_selector(
    scene: &ModelScene,
    selector: &NormalizedSelector,
) -> Result<(), ApiError> {
    match scene {
        ModelScene::Spine(scene) => {
            if let Some(skin) = &selector.skin
                && !scene.skins.iter().any(|item| &item.name == skin)
            {
                return Err(invalid_selector("selector.skin", "unknown_selector_value"));
            }
            if let Some(animation) = &selector.animation
                && !scene.animations.iter().any(|name| name == animation)
            {
                return Err(invalid_selector(
                    "selector.animation",
                    "unknown_selector_value",
                ));
            }
        }
        ModelScene::Live2d(scene) => {
            if let Some(animation) = &selector.animation
                && !scene.motion_groups.iter().any(|name| name == animation)
                && !scene.motions.iter().any(|name| name == animation)
            {
                return Err(invalid_selector(
                    "selector.animation",
                    "unknown_selector_value",
                ));
            }
            if let Some(expression) = &selector.expression
                && !scene.expressions.iter().any(|name| name == expression)
            {
                return Err(invalid_selector(
                    "selector.expression",
                    "unknown_selector_value",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_selector_support(
    family: &str,
    selector: &ModelPreviewSelector,
) -> Result<(), ApiError> {
    match family {
        "3d" => {
            if selector.skin.is_some() {
                return Err(invalid_selector("selector.skin", "selector_not_supported"));
            }
            if selector.animation.is_some() {
                return Err(invalid_selector(
                    "selector.animation",
                    "selector_not_supported",
                ));
            }
            if selector.expression.is_some() {
                return Err(invalid_selector(
                    "selector.expression",
                    "selector_not_supported",
                ));
            }
            if selector.sample_ms.is_some() {
                return Err(invalid_selector(
                    "selector.sample_ms",
                    "selector_not_supported",
                ));
            }
        }
        "spine" => {
            if selector.views.is_some() {
                return Err(invalid_selector("selector.views", "selector_not_supported"));
            }
            if selector.expression.is_some() {
                return Err(invalid_selector(
                    "selector.expression",
                    "selector_not_supported",
                ));
            }
        }
        "live2d" => {
            if selector.views.is_some() {
                return Err(invalid_selector("selector.views", "selector_not_supported"));
            }
            if selector.skin.is_some() {
                return Err(invalid_selector("selector.skin", "selector_not_supported"));
            }
            if selector.sample_ms.is_some() {
                return Err(invalid_selector(
                    "selector.sample_ms",
                    "selector_not_supported",
                ));
            }
        }
        _ => {
            if selector.views.is_some()
                || selector.skin.is_some()
                || selector.animation.is_some()
                || selector.expression.is_some()
                || selector.sample_ms.is_some()
            {
                return Err(invalid_selector("selector", "selector_not_supported"));
            }
        }
    }
    Ok(())
}

fn normalize_selector(
    family: &str,
    requested: &ModelPreviewSelector,
    target_count_hint: Option<usize>,
) -> Result<NormalizedSelector, ApiError> {
    let width = requested.width.unwrap_or(256);
    let height = requested.height.unwrap_or(256);
    if !(16..=MAX_MODEL_RENDER_CELL).contains(&width) {
        return Err(invalid_selector("selector.width", "out_of_range")
            .with_detail("min", 16)
            .with_detail("max", MAX_MODEL_RENDER_CELL));
    }
    if !(16..=MAX_MODEL_RENDER_CELL).contains(&height) {
        return Err(invalid_selector("selector.height", "out_of_range")
            .with_detail("min", 16)
            .with_detail("max", MAX_MODEL_RENDER_CELL));
    }
    let background = requested
        .background
        .unwrap_or(PreviewBackground::Checkerboard);
    let views = match family {
        "3d" => match &requested.views {
            None => vec![
                "front".to_string(),
                "right".to_string(),
                "back".to_string(),
                "top".to_string(),
            ],
            Some(views) => {
                if views.is_empty() {
                    return Err(invalid_selector("selector.views", "invalid_value"));
                }
                if views.len() > 16 {
                    return Err(
                        invalid_selector("selector.views", "out_of_range").with_detail("max", 16)
                    );
                }
                for view in views {
                    if !matches!(view.as_str(), "front" | "right" | "back" | "top") {
                        return Err(invalid_selector("selector.views", "invalid_value")
                            .with_detail("view", view.clone()));
                    }
                }
                views.clone()
            }
        },
        _ => Vec::new(),
    };
    let sample_ms = match family {
        "spine" => {
            if requested.sample_ms.is_some() && requested.animation.is_none() {
                return Err(invalid_selector("selector.sample_ms", "animation_required"));
            }
            requested
                .animation
                .as_ref()
                .map(|_| requested.sample_ms.unwrap_or(0))
        }
        _ => None,
    };
    let columns = match requested.columns {
        Some(columns) if (1..=16).contains(&columns) => columns,
        Some(_) => {
            return Err(invalid_selector("selector.columns", "out_of_range")
                .with_detail("min", 1)
                .with_detail("max", 16));
        }
        None => {
            let count = if family == "3d" {
                views.len().max(1)
            } else {
                target_count_hint.unwrap_or(1).max(1)
            };
            if family == "3d" {
                if count <= 2 { count as u32 } else { 2 }
            } else {
                count.min(4) as u32
            }
        }
    };
    Ok(NormalizedSelector {
        views,
        skin: requested.skin.clone(),
        animation: requested.animation.clone(),
        expression: requested.expression.clone(),
        sample_ms,
        background,
        width,
        height,
        columns,
    })
}

#[derive(Debug, Clone)]
struct RenderCell {
    frame_key: String,
    source_file: FileRole,
    source_file_ordinal: u32,
    source_rect: Rect,
    source_size: Option<Size>,
    rotated: Option<bool>,
    trim: Option<Rect>,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

const DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

fn put_pixel(image: &mut [u8], width: u32, height: u32, x: u32, y: u32, pixel: [u8; 4]) {
    if x >= width || y >= height {
        return;
    }
    let index = ((y as usize) * (width as usize) + x as usize) * 4;
    if index + 4 <= image.len() {
        image[index..index + 4].copy_from_slice(&pixel);
    }
}

fn background_pixel(background: PreviewBackground, x: u32, y: u32) -> [u8; 4] {
    match background {
        PreviewBackground::Checkerboard => {
            if ((x / 8) + (y / 8)).is_multiple_of(2) {
                [0xCC, 0xCC, 0xCC, 255]
            } else {
                [0xFF, 0xFF, 0xFF, 255]
            }
        }
        PreviewBackground::Light => [0xF5, 0xF5, 0xF5, 255],
        PreviewBackground::Dark => [0x20, 0x20, 0x20, 255],
    }
}

fn draw_label(
    image: &mut [u8],
    width: u32,
    height: u32,
    label: u32,
    x: u32,
    y: u32,
    color: [u8; 4],
) {
    let text = label.to_string();
    let mut cursor = x;
    for ch in text.chars() {
        let Some(digit) = ch.to_digit(10) else {
            continue;
        };
        for (row, bits) in DIGITS[digit as usize].iter().enumerate() {
            for col in 0..5u32 {
                if bits & (1 << (4 - col)) != 0 {
                    put_pixel(image, width, height, cursor + col, y + row as u32, color);
                }
            }
        }
        cursor += 6;
    }
}

fn alpha_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let a = src[3] as u32;
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return src;
    }
    let inv = 255 - a;
    [
        ((src[0] as u32 * a + dst[0] as u32 * inv) / 255) as u8,
        ((src[1] as u32 * a + dst[1] as u32 * inv) / 255) as u8,
        ((src[2] as u32 * a + dst[2] as u32 * inv) / 255) as u8,
        255,
    ]
}

fn scale_contain(
    source: &[u8],
    source_w: u32,
    source_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<Vec<u8>, ApiError> {
    if source_w == 0
        || source_h == 0
        || source.len() < (source_w as usize) * (source_h as usize) * 4
    {
        return Err(render_failed("invalid source pixels for model preview"));
    }
    let mut out = vec![0u8; (target_w as usize) * (target_h as usize) * 4];
    if target_w == 0 || target_h == 0 {
        return Ok(out);
    }
    // Integer fixed-point contain scaling (16-bit fractional precision).
    let scale_w = ((target_w as u64) << 16) / source_w as u64;
    let scale_h = ((target_h as u64) << 16) / source_h as u64;
    let scale = scale_w.min(scale_h).max(1);
    let drawn_w = (((source_w as u64) * scale) >> 16).max(1) as u32;
    let drawn_h = (((source_h as u64) * scale) >> 16).max(1) as u32;
    let offset_x = (target_w.saturating_sub(drawn_w)) / 2;
    let offset_y = (target_h.saturating_sub(drawn_h)) / 2;
    for y in 0..drawn_h {
        for x in 0..drawn_w {
            let sx = (((x as u64) << 16) / scale).min(source_w as u64 - 1) as u32;
            let sy = (((y as u64) << 16) / scale).min(source_h as u64 - 1) as u32;
            let src_index = ((sy as usize) * (source_w as usize) + sx as usize) * 4;
            let dst_index =
                (((offset_y + y) as usize) * (target_w as usize) + (offset_x + x) as usize) * 4;
            out[dst_index..dst_index + 4].copy_from_slice(&source[src_index..src_index + 4]);
        }
    }
    Ok(out)
}

fn compose_sheet(
    cells: &[RenderCell],
    background: PreviewBackground,
    columns: u32,
    kind: PreviewKind,
) -> Result<(crate::preview::processor::PreviewLayout, Vec<u8>), ApiError> {
    let params = crate::preview::processor::LayoutParams::default();
    let request = crate::preview::processor::LayoutRequest {
        kind,
        background,
        columns,
        frames: cells
            .iter()
            .map(|cell| crate::preview::processor::FrameLayoutInput {
                frame_key: cell.frame_key.clone(),
                empty: false,
                source_rect: cell.source_rect,
                display_size: Size {
                    width: cell.width,
                    height: cell.height,
                },
            })
            .collect(),
    };
    let layout = crate::preview::processor::compute_layout_for_preview(params, &request)?;
    let mut image = vec![0u8; (layout.width as usize) * (layout.height as usize) * 4];
    for y in 0..layout.height {
        for x in 0..layout.width {
            let pixel = background_pixel(background, x, y);
            put_pixel(&mut image, layout.width, layout.height, x, y, pixel);
        }
    }
    for (index, cell) in cells.iter().enumerate() {
        let rect = layout.frames[index];
        for y in 0..rect.height.min(cell.height) {
            for x in 0..rect.width.min(cell.width) {
                let src_index = ((y as usize) * (cell.width as usize) + x as usize) * 4;
                if src_index + 4 > cell.pixels.len() {
                    continue;
                }
                let src = [
                    cell.pixels[src_index],
                    cell.pixels[src_index + 1],
                    cell.pixels[src_index + 2],
                    cell.pixels[src_index + 3],
                ];
                let dx = rect.x + x;
                let dy = rect.y + y;
                let dst_index = ((dy as usize) * (layout.width as usize) + dx as usize) * 4;
                let dst = [
                    image[dst_index],
                    image[dst_index + 1],
                    image[dst_index + 2],
                    image[dst_index + 3],
                ];
                let blended = alpha_over(dst, src);
                image[dst_index..dst_index + 4].copy_from_slice(&blended);
            }
        }
        let label_color = match background {
            PreviewBackground::Dark => [0xEE, 0xEE, 0xEE, 255],
            _ => [0x20, 0x20, 0x20, 255],
        };
        let label_y = rect.y.saturating_sub(params.label_height).saturating_add(4);
        draw_label(
            &mut image,
            layout.width,
            layout.height,
            index as u32 + 1,
            rect.x.saturating_add(4),
            label_y,
            label_color,
        );
    }
    let bytes = crate::preview::processor::encode_rgba_png_bounded(
        layout.width,
        layout.height,
        &image,
        64 * 1024 * 1024,
    )?;
    let _ = (kind, image);
    Ok((layout, bytes))
}

fn render_failed(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message.into())
        .with_detail("reason", "render_failed")
        .with_detail("field", "selector")
}

fn file_hash_key(version: &VersionRow) -> Vec<Value> {
    version
        .file_refs
        .iter()
        .map(|file| {
            json!({
                "role": crate::assets::role_as_str(file.role),
                "ordinal": file.ordinal,
                "relative_path": file.relative_path,
                "blob_sha256": file.blob_sha256,
                "mime": file.mime,
                "size_bytes": file.size_bytes,
            })
        })
        .collect()
}

fn model_cache_key(
    asset_id: &str,
    version: &VersionRow,
    family: &str,
    renderer: &ProcessorRef,
    primary_renderer: Option<&ProcessorRef>,
    fallback: Option<&str>,
    selector: &NormalizedSelector,
) -> Value {
    json!({
        "cache_kind": "model_preview",
        "family": family,
        "renderer": {"id": renderer.id, "version": renderer.version},
        "primary_renderer": primary_renderer.map(|r| json!({"id": r.id, "version": r.version})),
        "fallback": fallback,
        "selector": selector_json(selector),
        "asset_id": asset_id,
        "version_id": version.version_id,
        "files": file_hash_key(version),
        "layout": {"margin": 8, "gap": 8, "label_height": 16},
    })
}

// ---------------------------------------------------------------------------
// 3D orthographic z-buffer rasterizer (integer/fixed-point core)
// ---------------------------------------------------------------------------

fn view_project(view: &str, point: [f64; 3]) -> Option<(f64, f64, f64)> {
    match view {
        "front" => Some((point[0], point[1], point[2])),
        "right" => Some((-point[2], point[1], point[0])),
        "back" => Some((-point[0], point[1], -point[2])),
        "top" => Some((point[0], -point[2], point[1])),
        _ => None,
    }
}

fn edge(ax: i128, ay: i128, bx: i128, by: i128, cx: i128, cy: i128) -> i128 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len <= 1e-12 {
        None
    } else {
        Some([v[0] / len, v[1] / len, v[2] / len])
    }
}

fn raster_scene(
    scene: &GltfScene,
    view: &str,
    width: u32,
    height: u32,
    flip_v: bool,
) -> Result<Vec<u8>, ApiError> {
    let bounds_min = scene.bounds_min;
    let bounds_max = scene.bounds_max;
    if bounds_min
        .iter()
        .chain(bounds_max.iter())
        .any(|value| !value.is_finite())
    {
        return Err(render_failed(
            "model geometry contains non-finite positions",
        ));
    }
    let corners = [
        [bounds_min[0], bounds_min[1], bounds_min[2]],
        [bounds_max[0], bounds_min[1], bounds_min[2]],
        [bounds_min[0], bounds_max[1], bounds_min[2]],
        [bounds_max[0], bounds_max[1], bounds_min[2]],
        [bounds_min[0], bounds_min[1], bounds_max[2]],
        [bounds_max[0], bounds_min[1], bounds_max[2]],
        [bounds_min[0], bounds_max[1], bounds_max[2]],
        [bounds_max[0], bounds_max[1], bounds_max[2]],
    ];
    let mut hmin = f64::INFINITY;
    let mut hmax = f64::NEG_INFINITY;
    let mut vmin = f64::INFINITY;
    let mut vmax = f64::NEG_INFINITY;
    let mut dmin = f64::INFINITY;
    let mut dmax = f64::NEG_INFINITY;
    for corner in corners {
        let Some((h, v, d)) = view_project(view, corner) else {
            return Err(render_failed("unknown orthographic view"));
        };
        hmin = hmin.min(h);
        hmax = hmax.max(h);
        vmin = vmin.min(v);
        vmax = vmax.max(v);
        dmin = dmin.min(d);
        dmax = dmax.max(d);
    }
    if !hmin.is_finite() || !hmax.is_finite() || !vmin.is_finite() || !vmax.is_finite() {
        return Err(render_failed("model bounds are invalid"));
    }
    let margin = 2.0;
    let avail_w = (width as f64 - 2.0 * margin).max(1.0);
    let avail_h = (height as f64 - 2.0 * margin).max(1.0);
    let span_h = (hmax - hmin).abs().max(1e-9);
    let span_v = (vmax - vmin).abs().max(1e-9);
    let scale = (avail_w / span_h).min(avail_h / span_v);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(render_failed("model projection scale is invalid"));
    }
    let offset_x = margin + (avail_w - span_h * scale) / 2.0;
    let offset_y = margin + (avail_h - span_v * scale) / 2.0;
    let span_d = (dmax - dmin).abs();
    let project = |point: [f64; 3]| -> Result<([i32; 2], i64), ApiError> {
        if point.iter().any(|value| !value.is_finite()) {
            return Err(render_failed(
                "model geometry contains non-finite positions",
            ));
        }
        let (h, v, d) =
            view_project(view, point).ok_or_else(|| render_failed("unknown orthographic view"))?;
        let sx = (offset_x + (h - hmin) * scale).round();
        let sy = (offset_y + (vmax - v) * scale).round();
        if !sx.is_finite() || !sy.is_finite() {
            return Err(render_failed("projected vertex is invalid"));
        }
        let sx = sx.clamp(0.0, width as f64) as i32;
        let sy = sy.clamp(0.0, height as f64) as i32;
        let depth = if span_d <= 1e-9 {
            0
        } else {
            (((d - dmin) / span_d) * 1_000_000.0).round() as i64
        };
        Ok(([sx, sy], depth))
    };
    let mut z_buffer = vec![i64::MIN; (width as usize) * (height as usize)];
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    let light = normalize3([0.35, 0.55, 0.76]).unwrap_or([0.0, 0.0, 1.0]);
    let material_default = GltfScene::default_material();
    for triangle in &scene.triangles {
        let material = scene
            .materials
            .get(triangle.material)
            .unwrap_or(&material_default);
        let texture = material
            .texture
            .and_then(|index| scene.textures.get(index))
            .and_then(|texture| texture.as_ref());
        let mut projected = Vec::with_capacity(3);
        for position in &triangle.positions {
            let (xy, depth) = project(*position)?;
            projected.push((xy, depth));
        }
        let [p0, p1, p2] = triangle.positions;
        let geometric_normal = normalize3([
            (p1[1] - p0[1]) * (p2[2] - p0[2]) - (p1[2] - p0[2]) * (p2[1] - p0[1]),
            (p1[2] - p0[2]) * (p2[0] - p0[0]) - (p1[0] - p0[0]) * (p2[2] - p0[2]),
            (p1[0] - p0[0]) * (p2[1] - p0[1]) - (p1[1] - p0[1]) * (p2[0] - p0[0]),
        ]);
        let face_normal = triangle
            .normals
            .and_then(|normals| {
                let sum = [
                    normals[0][0] + normals[1][0] + normals[2][0],
                    normals[0][1] + normals[1][1] + normals[2][1],
                    normals[0][2] + normals[1][2] + normals[2][2],
                ];
                normalize3(sum)
            })
            .or(geometric_normal);
        let brightness = match face_normal {
            Some(normal) => {
                let dot =
                    (normal[0] * light[0] + normal[1] * light[1] + normal[2] * light[2]).abs();
                (72.0 + 183.0 * dot).round().clamp(48.0, 255.0) as u32
            }
            None => 180,
        };
        let uvs = triangle.uvs.map(|uvs| {
            uvs.map(|uv| {
                let v = if flip_v { 1.0 - uv[1] } else { uv[1] };
                [
                    (uv[0] * 65536.0).round() as i64,
                    (v * 65536.0).round() as i64,
                ]
            })
        });
        let [xy0, xy1, xy2] = [projected[0].0, projected[1].0, projected[2].0];
        let [d0, d1, d2] = [projected[0].1, projected[1].1, projected[2].1];
        let ax = xy0[0] as i128 * 2;
        let ay = xy0[1] as i128 * 2;
        let bx = xy1[0] as i128 * 2;
        let by = xy1[1] as i128 * 2;
        let cx = xy2[0] as i128 * 2;
        let cy = xy2[1] as i128 * 2;
        let area = edge(ax, ay, bx, by, cx, cy);
        if area == 0 {
            continue;
        }
        let min_x = xy0[0].min(xy1[0]).min(xy2[0]).saturating_sub(1).max(0);
        let max_x = xy0[0]
            .max(xy1[0])
            .max(xy2[0])
            .saturating_add(1)
            .min(width as i32 - 1);
        let min_y = xy0[1].min(xy1[1]).min(xy2[1]).saturating_sub(1).max(0);
        let max_y = xy0[1]
            .max(xy1[1])
            .max(xy2[1])
            .saturating_add(1)
            .min(height as i32 - 1);
        if max_x < min_x || max_y < min_y {
            continue;
        }
        let positive = area > 0;
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let px2 = px as i128 * 2 + 1;
                let py2 = py as i128 * 2 + 1;
                let w0 = edge(bx, by, cx, cy, px2, py2);
                let w1 = edge(cx, cy, ax, ay, px2, py2);
                let w2 = edge(ax, ay, bx, by, px2, py2);
                let inside = if positive {
                    w0 >= 0 && w1 >= 0 && w2 >= 0
                } else {
                    w0 <= 0 && w1 <= 0 && w2 <= 0
                };
                if !inside {
                    continue;
                }
                let depth = ((w0 * d0 as i128 + w1 * d1 as i128 + w2 * d2 as i128) / area) as i64;
                let index = (py as usize) * (width as usize) + px as usize;
                if depth < z_buffer[index] {
                    continue;
                }
                let (mut color, _) = match texture {
                    Some(texture) if uvs.is_some() => {
                        let uvs = uvs.unwrap();
                        let u = ((w0 * uvs[0][0] as i128
                            + w1 * uvs[1][0] as i128
                            + w2 * uvs[2][0] as i128)
                            / area)
                            .clamp(0, 65535) as i64;
                        let v = ((w0 * uvs[0][1] as i128
                            + w1 * uvs[1][1] as i128
                            + w2 * uvs[2][1] as i128)
                            / area)
                            .clamp(0, 65535) as i64;
                        let tx = (((u as i128 * texture.width as i128) >> 16)
                            .clamp(0, texture.width as i128 - 1))
                            as usize;
                        let ty = (((v as i128 * texture.height as i128) >> 16)
                            .clamp(0, texture.height as i128 - 1))
                            as usize;
                        let ti = (ty * texture.width as usize + tx) * 4;
                        let texel = if ti + 4 <= texture.rgba.len() {
                            [
                                texture.rgba[ti],
                                texture.rgba[ti + 1],
                                texture.rgba[ti + 2],
                                texture.rgba[ti + 3],
                            ]
                        } else {
                            [255, 255, 255, 255]
                        };
                        let alpha = (texel[3] as u32 * material.base_color[3] as u32 / 255) as u8;
                        ([texel[0], texel[1], texel[2], alpha], ())
                    }
                    _ => (material.base_color, ()),
                };
                if color[3] > 0 {
                    color[0] = ((color[0] as u32 * brightness) / 255) as u8;
                    color[1] = ((color[1] as u32 * brightness) / 255) as u8;
                    color[2] = ((color[2] as u32 * brightness) / 255) as u8;
                    z_buffer[index] = depth;
                    let pi = index * 4;
                    pixels[pi..pi + 4].copy_from_slice(&color);
                }
            }
        }
    }
    Ok(pixels)
}

fn render_raster_cells(
    scene: &GltfScene,
    views: &[String],
    width: u32,
    height: u32,
    flip_v: bool,
) -> Result<Vec<RenderCell>, ApiError> {
    let _ = scene.truncated;
    let mut cells = Vec::with_capacity(views.len());
    for view in views {
        let pixels = raster_scene(scene, view, width, height, flip_v)?;
        cells.push(RenderCell {
            frame_key: view.clone(),
            source_file: FileRole::Primary,
            source_file_ordinal: 0,
            source_rect: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            source_size: None,
            rotated: None,
            trim: None,
            width,
            height,
            pixels,
        });
    }
    Ok(cells)
}

fn obj_as_gltf_scene(scene: &ObjScene) -> GltfScene {
    GltfScene {
        triangles: scene.triangles.clone(),
        materials: scene.materials.clone(),
        textures: scene.textures.clone(),
        bounds_min: scene.bounds_min,
        bounds_max: scene.bounds_max,
        truncated: scene.truncated,
    }
}

// ---------------------------------------------------------------------------
// Texture based sheets (Spine collage, Live2D sheet, texture thumb fallback)
// ---------------------------------------------------------------------------

fn load_png_map<'a>(
    files: &'a [PackageFile],
) -> Result<HashMap<String, Cow<'a, crate::preview::media::DecodedPixels>>, ApiError> {
    let mut map = HashMap::new();
    let mut budget = TextureBudget::new();
    for file in files {
        let is_still_image = crate::content::is_still_image_mime(&file.mime)
            || crate::preview::media::still_image_mime_from_magic(&file.bytes).is_some();
        if !is_still_image {
            continue;
        }
        budget.reserve_file(file)?;
        let decoded = decode_texture_png(file)?;
        map.insert(file.relative_path.clone(), decoded);
    }
    Ok(map)
}

struct SpineCells {
    cells: Vec<RenderCell>,
    skin: Option<String>,
    animation: Option<String>,
    truncated: bool,
}

fn spine_cells(
    scene: &SpineScene,
    selector: &NormalizedSelector,
    files_by_path: &HashMap<String, Cow<'_, crate::preview::media::DecodedPixels>>,
) -> Result<SpineCells, ApiError> {
    let skin = match &selector.skin {
        Some(name) => scene
            .skins
            .iter()
            .find(|skin| &skin.name == name)
            .ok_or_else(|| invalid_selector("selector.skin", "unknown_selector_value"))?,
        None => scene
            .skins
            .iter()
            .find(|skin| skin.name == "default")
            .or_else(|| scene.skins.first())
            .ok_or_else(|| invalid_selector("selector.skin", "unknown_selector_value"))?,
    };
    if let Some(animation) = &selector.animation
        && !scene.animations.iter().any(|name| name == animation)
    {
        return Err(invalid_selector(
            "selector.animation",
            "unknown_selector_value",
        ));
    }
    let mut cells = Vec::new();
    let mut truncated = false;
    for attachment in &skin.attachments {
        let Some(region_index) = attachment.region else {
            continue;
        };
        if cells.len() >= MAX_MODEL_PREVIEW_FRAMES {
            truncated = true;
            break;
        }
        let region = &scene.regions[region_index];
        let pixels = files_by_path
            .get(&region.page_relative_path)
            .ok_or_else(|| {
                render_failed(format!(
                    "Spine page texture `{}` is missing from the version package",
                    region.page_relative_path
                ))
            })?;
        if !region.valid
            || region.rect.x as u64 + region.rect.width as u64 > pixels.width as u64
            || region.rect.y as u64 + region.rect.height as u64 > pixels.height as u64
        {
            return Err(render_failed(format!(
                "Spine atlas region `{}` is outside page bounds",
                region.key
            )));
        }
        // Extract the atlas region content using the shared compose helper.
        let content_w = if region.rotated {
            region.rect.height
        } else {
            region.rect.width
        };
        let content_h = if region.rotated {
            region.rect.width
        } else {
            region.rect.height
        };
        let content = crate::preview::processor::compose_frame_pixels(
            &pixels.rgba,
            pixels.width,
            pixels.height,
            region.rect,
            region.rotated,
            None,
            content_w,
            content_h,
        )?;
        let scaled = scale_contain(
            &content,
            content_w,
            content_h,
            selector.width,
            selector.height,
        )?;
        cells.push(RenderCell {
            frame_key: format!("{}/{}", attachment.slot, attachment.attachment),
            source_file: region.page_role,
            source_file_ordinal: region.page_ordinal,
            source_rect: region.rect,
            source_size: region.source_size,
            rotated: region.rotated.then_some(true),
            trim: region.trim,
            width: selector.width,
            height: selector.height,
            pixels: scaled,
        });
    }
    if cells.is_empty() {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "selected Spine skin has no renderable atlas attachments",
        )
        .with_detail("reason", "no_renderable_geometry"));
    }
    Ok(SpineCells {
        cells,
        skin: Some(skin.name.clone()),
        animation: selector.animation.clone(),
        truncated,
    })
}

fn live2d_cells(
    scene: &Live2dScene,
    selector: &NormalizedSelector,
    files_by_path: &HashMap<String, Cow<'_, crate::preview::media::DecodedPixels>>,
) -> Result<(Vec<RenderCell>, bool), ApiError> {
    if let Some(animation) = &selector.animation
        && !scene.motion_groups.iter().any(|name| name == animation)
        && !scene.motions.iter().any(|name| name == animation)
    {
        return Err(invalid_selector(
            "selector.animation",
            "unknown_selector_value",
        ));
    }
    if let Some(expression) = &selector.expression
        && !scene.expressions.iter().any(|name| name == expression)
    {
        return Err(invalid_selector(
            "selector.expression",
            "unknown_selector_value",
        ));
    }
    if scene.textures.is_empty() {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "Live2D model has no textures to render",
        )
        .with_detail("reason", "no_renderable_geometry"));
    }
    let mut cells = Vec::with_capacity(scene.textures.len().min(MAX_MODEL_PREVIEW_FRAMES));
    let mut truncated = false;
    for (index, texture) in scene.textures.iter().enumerate() {
        if cells.len() >= MAX_MODEL_PREVIEW_FRAMES {
            truncated = true;
            break;
        }
        let pixels = files_by_path.get(&texture.relative_path).ok_or_else(|| {
            render_failed(format!(
                "Live2D texture `{}` is missing from the version package",
                texture.relative_path
            ))
        })?;
        let scaled = scale_contain(
            &pixels.rgba,
            pixels.width,
            pixels.height,
            selector.width,
            selector.height,
        )?;
        cells.push(RenderCell {
            frame_key: format!("texture-{index}"),
            source_file: texture.role,
            source_file_ordinal: texture.ordinal,
            source_rect: Rect {
                x: 0,
                y: 0,
                width: pixels.width,
                height: pixels.height,
            },
            source_size: Some(Size {
                width: pixels.width,
                height: pixels.height,
            }),
            rotated: None,
            trim: None,
            width: selector.width,
            height: selector.height,
            pixels: scaled,
        });
    }
    Ok((cells, truncated))
}

fn fallback_cells(
    scene: &ModelScene,
    selector: &NormalizedSelector,
    files: &[PackageFile],
    files_by_path: &HashMap<String, Cow<'_, crate::preview::media::DecodedPixels>>,
) -> Result<(Vec<RenderCell>, bool), ApiError> {
    let mut cells = Vec::new();
    let mut truncated = false;
    match scene {
        ModelScene::Gltf(scene) => {
            for (index, texture) in scene.textures.iter().enumerate() {
                if cells.len() >= MAX_MODEL_PREVIEW_FRAMES {
                    truncated = true;
                    break;
                }
                if let Some(texture) = texture {
                    let scaled = scale_contain(
                        texture.rgba.as_slice(),
                        texture.width,
                        texture.height,
                        selector.width,
                        selector.height,
                    )?;
                    cells.push(RenderCell {
                        frame_key: format!("texture-{index}"),
                        source_file: FileRole::Primary,
                        source_file_ordinal: 0,
                        source_rect: Rect {
                            x: 0,
                            y: 0,
                            width: texture.width,
                            height: texture.height,
                        },
                        source_size: Some(Size {
                            width: texture.width,
                            height: texture.height,
                        }),
                        rotated: None,
                        trim: None,
                        width: selector.width,
                        height: selector.height,
                        pixels: scaled,
                    });
                }
            }
        }
        ModelScene::Obj(scene) => {
            for (index, texture) in scene.textures.iter().enumerate() {
                if cells.len() >= MAX_MODEL_PREVIEW_FRAMES {
                    truncated = true;
                    break;
                }
                if let Some(texture) = texture {
                    let scaled = scale_contain(
                        texture.rgba.as_slice(),
                        texture.width,
                        texture.height,
                        selector.width,
                        selector.height,
                    )?;
                    cells.push(RenderCell {
                        frame_key: format!("texture-{index}"),
                        source_file: FileRole::Primary,
                        source_file_ordinal: 0,
                        source_rect: Rect {
                            x: 0,
                            y: 0,
                            width: texture.width,
                            height: texture.height,
                        },
                        source_size: Some(Size {
                            width: texture.width,
                            height: texture.height,
                        }),
                        rotated: None,
                        trim: None,
                        width: selector.width,
                        height: selector.height,
                        pixels: scaled,
                    });
                }
            }
        }
        _ => {}
    }
    if cells.is_empty() {
        for file in files {
            if !crate::content::is_still_image_mime(&file.mime)
                && crate::preview::media::still_image_mime_from_magic(&file.bytes).is_none()
            {
                continue;
            }
            if cells.len() >= MAX_MODEL_PREVIEW_FRAMES {
                truncated = true;
                break;
            }
            let Some(pixels) = files_by_path.get(&file.relative_path) else {
                continue;
            };
            let scaled = scale_contain(
                &pixels.rgba,
                pixels.width,
                pixels.height,
                selector.width,
                selector.height,
            )?;
            cells.push(RenderCell {
                frame_key: format!("texture-{}", cells.len()),
                source_file: file.role,
                source_file_ordinal: file.ordinal,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: pixels.width,
                    height: pixels.height,
                },
                source_size: Some(Size {
                    width: pixels.width,
                    height: pixels.height,
                }),
                rotated: None,
                trim: None,
                width: selector.width,
                height: selector.height,
                pixels: scaled,
            });
        }
    }
    if cells.is_empty() {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "no model renderer or texture thumbnail is available",
        )
        .with_detail("reason", "renderer_unavailable")
        .with_detail("fallback", "texture_thumb"));
    }
    Ok((cells, truncated))
}

// ---------------------------------------------------------------------------
// Public build / render entry points
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn build_manifest_and_bytes(
    asset_id: &str,
    version: &VersionRow,
    descriptor_format: &str,
    family: &str,
    selector: &NormalizedSelector,
    renderer: ProcessorRef,
    primary_renderer: Option<ProcessorRef>,
    fallback: Option<String>,
    cells: Vec<RenderCell>,
    meta_fields: ModelPreviewFields,
    warnings: Vec<shiori_api::ContentWarning>,
) -> Result<(PreviewManifest, Vec<u8>), ApiError> {
    let kind = if cells.len() == 1 {
        PreviewKind::Frame
    } else {
        PreviewKind::ContactSheet
    };
    if cells.is_empty() {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "model preview has no frames")
                .with_detail("reason", "no_frames"),
        );
    }
    let cache_key = model_cache_key(
        asset_id,
        version,
        family,
        &renderer,
        primary_renderer.as_ref(),
        fallback.as_deref(),
        selector,
    );
    let canonical = crate::storage::store::canonical_json(&cache_key);
    let preview_id = preview_id_from_key("pv_", &cache_key);
    let (layout, bytes) = compose_sheet(&cells, selector.background, selector.columns, kind)?;
    let selector_json_text = crate::storage::store::canonical_json(&selector_json(selector));
    let file_key_text =
        crate::storage::store::canonical_json(&Value::Array(file_hash_key(version)));
    let mut frames = Vec::with_capacity(cells.len());
    for (index, cell) in cells.iter().enumerate() {
        let pixel_sha = sha256_hex(&cell.pixels);
        let fingerprint = format!(
            "fp1_{}",
            sha256_hex(
                format!(
                    "shiori-model-view-v1\n{}@{}\n{}\n{}\n{}\n{}\n{}",
                    renderer.id,
                    renderer.version,
                    version.version_id,
                    cell.frame_key,
                    selector_json_text,
                    file_key_text,
                    pixel_sha
                )
                .as_bytes()
            )
        );
        let preview_rect = layout.frames.get(index).copied().unwrap_or(Rect {
            x: 0,
            y: 0,
            width: cell.width,
            height: cell.height,
        });
        frames.push(PreviewFrame {
            index: index as u32,
            label: index as u32 + 1,
            frame_key: cell.frame_key.clone(),
            empty: false,
            time_ms: None,
            source_rect: cell.source_rect,
            preview_rect,
            fingerprint,
            pixel_sha256: pixel_sha,
            source_file: Some(cell.source_file),
            source_file_ordinal: cell.source_file_ordinal,
            rotated: cell.rotated,
            trim: cell.trim,
            source_size: cell.source_size,
            pivot: None,
            target_time: None,
            target_time_ms: None,
            source_pts_ticks: None,
            source_pts_time_base: None,
            source_frame_key: None,
            decode_index: None,
        });
    }
    let _ = descriptor_format;
    let _ = canonical;
    let manifest = PreviewManifest {
        preview_id,
        kind,
        asset_id: asset_id.to_string(),
        version_id: version.version_id.clone(),
        sequence: None,
        background: selector.background,
        width: layout.width,
        height: layout.height,
        processor: renderer.clone(),
        frames,
        timed: None,
        model: Some(ModelPreviewMeta {
            family: family.to_string(),
            renderer,
            primary_renderer,
            fallback,
            selector: selector_struct(selector),
            views: selector.views.clone(),
            skin: meta_fields.skin,
            animation: meta_fields.animation,
            expression: meta_fields.expression,
            sample_ms: selector.sample_ms,
            labels: meta_fields.labels,
            warnings,
        }),
    };
    Ok((manifest, bytes))
}

struct ModelPreviewFields {
    skin: Option<String>,
    animation: Option<String>,
    expression: Option<String>,
    labels: Vec<String>,
}

pub(crate) fn build_model_preview(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    requested: &ModelPreviewSelector,
    force_fallback: Option<bool>,
    profile_format_id: Option<&str>,
) -> Result<(PreviewManifest, Vec<u8>), ApiError> {
    let files = package_files_for_version(state, version)?;
    let primary = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let descriptor = detect_format(primary, &files);
    let format_id = profile_format_id
        .filter(|id| format_descriptor(id).is_some())
        .unwrap_or(descriptor.format_id);
    let format_descriptor =
        format_descriptor(format_id).unwrap_or_else(|| format_descriptor("opaque").unwrap());
    let family = super::family_for_format_id(format_id);
    let primary_renderer = if format_descriptor.capabilities.preview {
        primary_renderer_for_family(family)
    } else {
        None
    };
    let parsed_doc: Option<ModelDocument> =
        match parse_model_document(format_descriptor, primary, &files) {
            Ok(doc) => Some(doc),
            Err(error)
                if matches!(
                    format_id,
                    "spine_skel" | "moc3" | "fbx" | "blend" | "opaque"
                ) =>
            {
                let _ = error;
                None
            }
            Err(error) => return Err(error),
        };
    let parse_state = parsed_doc
        .as_ref()
        .map(|doc| doc.content.parse_state)
        .unwrap_or(ContentParseState::Unsupported);
    validate_selector_support(family, requested)?;
    let target_hint = match parsed_doc.as_ref().map(|doc| &doc.scene) {
        Some(ModelScene::Gltf(scene)) => Some(scene.triangles.len()),
        Some(ModelScene::Obj(scene)) => Some(scene.triangles.len()),
        Some(ModelScene::Spine(scene)) => {
            scene.skins.iter().map(|skin| skin.attachments.len()).max()
        }
        Some(ModelScene::Live2d(scene)) => Some(scene.textures.len()),
        _ => None,
    };
    let selector = normalize_selector(family, requested, target_hint)?;
    if let Some(doc) = parsed_doc.as_ref() {
        validate_scene_selector(&doc.scene, &selector)?;
    }
    let mut warnings = parsed_doc
        .as_ref()
        .map(|doc| doc.content.warnings.clone())
        .unwrap_or_default();
    let preview_truncated_warning = |warnings: &mut Vec<shiori_api::ContentWarning>| {
        warnings.push(shiori_api::ContentWarning {
            code: "model_preview_frames_truncated".to_string(),
            message: format!("model preview was truncated to {MAX_MODEL_PREVIEW_FRAMES} frames"),
            details: std::collections::BTreeMap::new(),
        });
    };
    let files_by_path = load_png_map(&files)?;

    let use_fallback = || -> bool {
        match force_fallback {
            Some(value) => value,
            None => renderer_disabled(),
        }
    };

    if forced_render_failure() {
        return Err(render_failed("model renderer test failure"));
    }

    if use_fallback() {
        if primary_renderer.is_none()
            && parse_state != ContentParseState::Unsupported
            && parsed_doc.is_none()
        {
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "model format is not supported by a built-in renderer",
            )
            .with_detail("reason", "unsupported_format"));
        }
        let scene = parsed_doc
            .as_ref()
            .map(|doc| &doc.scene)
            .unwrap_or(&ModelScene::Unsupported);
        let (mut cells, truncated) = fallback_cells(scene, &selector, &files, &files_by_path)?;
        if truncated {
            preview_truncated_warning(&mut warnings);
        }
        for (index, cell) in cells.iter_mut().enumerate() {
            cell.frame_key = format!("texture-{index}");
        }
        if cells.len() > selector.columns.max(1) as usize {
            // Leave columns as selected; layout handles rows.
        }
        let mut fallback_warnings = warnings.clone();
        fallback_warnings.push(shiori_api::ContentWarning {
            code: "model_renderer_fallback".to_string(),
            message: "model preview uses the texture thumbnail fallback".to_string(),
            details: Default::default(),
        });
        let labels = live2d_labels(parsed_doc.as_ref());
        return build_manifest_and_bytes(
            asset_id,
            version,
            format_id,
            family,
            &selector,
            texture_renderer(),
            primary_renderer,
            Some("texture_thumb".to_string()),
            cells,
            ModelPreviewFields {
                skin: selector.skin.clone(),
                animation: selector.animation.clone(),
                expression: selector.expression.clone(),
                labels,
            },
            fallback_warnings,
        );
    }

    let Some(doc) = parsed_doc.as_ref() else {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "model preview is unavailable for this binary package format",
        )
        .with_detail("reason", "unsupported_format"));
    };
    if matches!(doc.scene, ModelScene::Unsupported) {
        let scene = &doc.scene;
        let (mut cells, truncated) = match fallback_cells(scene, &selector, &files, &files_by_path)
        {
            Ok((cells, truncated)) => (cells, truncated),
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::UnsupportedType,
                    "model preview is unavailable for this binary package format",
                )
                .with_detail("reason", "unsupported_format"));
            }
        };
        if truncated {
            preview_truncated_warning(&mut warnings);
        }
        for (index, cell) in cells.iter_mut().enumerate() {
            cell.frame_key = format!("texture-{index}");
        }
        return build_manifest_and_bytes(
            asset_id,
            version,
            format_id,
            family,
            &selector,
            texture_renderer(),
            primary_renderer,
            Some("texture_thumb".to_string()),
            cells,
            ModelPreviewFields {
                skin: selector.skin.clone(),
                animation: selector.animation.clone(),
                expression: selector.expression.clone(),
                labels: Vec::new(),
            },
            warnings,
        );
    }
    let renderer = primary_renderer.ok_or_else(|| {
        ApiError::new(
            ErrorCode::UnsupportedType,
            "model format has no built-in renderer",
        )
        .with_detail("reason", "unsupported_format")
    })?;
    let mut fields = ModelPreviewFields {
        skin: selector.skin.clone(),
        animation: selector.animation.clone(),
        expression: selector.expression.clone(),
        labels: Vec::new(),
    };
    let cells = match &doc.scene {
        ModelScene::Gltf(scene) => {
            if scene.triangles.is_empty() {
                let (mut cells, truncated) =
                    fallback_cells(&doc.scene, &selector, &files, &files_by_path)?;
                if truncated {
                    preview_truncated_warning(&mut warnings);
                }
                for (index, cell) in cells.iter_mut().enumerate() {
                    cell.frame_key = format!("texture-{index}");
                }
                return build_manifest_and_bytes(
                    asset_id,
                    version,
                    format_id,
                    family,
                    &selector,
                    texture_renderer(),
                    Some(renderer),
                    Some("texture_thumb".to_string()),
                    cells,
                    fields,
                    warnings,
                );
            }
            render_raster_cells(
                scene,
                &selector.views,
                selector.width,
                selector.height,
                false,
            )?
        }
        ModelScene::Obj(scene) => {
            if scene.triangles.is_empty() {
                let (mut cells, truncated) =
                    fallback_cells(&doc.scene, &selector, &files, &files_by_path)?;
                if truncated {
                    preview_truncated_warning(&mut warnings);
                }
                for (index, cell) in cells.iter_mut().enumerate() {
                    cell.frame_key = format!("texture-{index}");
                }
                return build_manifest_and_bytes(
                    asset_id,
                    version,
                    format_id,
                    family,
                    &selector,
                    texture_renderer(),
                    Some(renderer),
                    Some("texture_thumb".to_string()),
                    cells,
                    fields,
                    warnings,
                );
            }
            let scene = obj_as_gltf_scene(scene);
            render_raster_cells(
                &scene,
                &selector.views,
                selector.width,
                selector.height,
                true,
            )?
        }
        ModelScene::Spine(scene) => {
            let cells_out = spine_cells(scene, &selector, &files_by_path)?;
            fields.skin = cells_out.skin;
            fields.animation = cells_out.animation;
            if cells_out.truncated {
                preview_truncated_warning(&mut warnings);
            }
            let cells = cells_out.cells;
            fields.labels = scene.animations.clone();
            cells
        }
        ModelScene::Live2d(scene) => {
            let (cells, truncated) = live2d_cells(scene, &selector, &files_by_path)?;
            if truncated {
                preview_truncated_warning(&mut warnings);
            }
            fields.labels = live2d_labels(Some(doc));
            cells
        }
        ModelScene::Unsupported => unreachable!("handled above"),
    };
    build_manifest_and_bytes(
        asset_id, version, format_id, family, &selector, renderer, None, None, cells, fields,
        warnings,
    )
}

fn live2d_labels(doc: Option<&ModelDocument>) -> Vec<String> {
    match doc.map(|doc| &doc.scene) {
        Some(ModelScene::Live2d(scene)) => {
            let mut labels = Vec::new();
            for group in &scene.motion_groups {
                labels.push(format!("motion_group:{group}"));
            }
            for motion in &scene.motions {
                labels.push(format!("motion:{motion}"));
            }
            for expression in &scene.expressions {
                labels.push(format!("expression:{expression}"));
            }
            labels
        }
        _ => Vec::new(),
    }
}

pub(crate) fn render_cached_model_manifest(
    state: &CoreState,
    manifest: &PreviewManifest,
    version: &VersionRow,
) -> Result<Vec<u8>, ApiError> {
    let meta = manifest.model.as_ref().ok_or_else(|| {
        crate::storage::db::internal_error("model preview", "manifest has no model metadata")
    })?;
    let force_fallback = meta
        .primary_renderer
        .as_ref()
        .is_some_and(|primary| primary != &meta.renderer)
        || meta.fallback.is_some() && meta.primary_renderer.is_none();
    if !force_fallback && renderer_disabled() {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "primary model renderer is disabled; cached primary preview cannot be rebuilt",
        )
        .with_detail("reason", "renderer_unavailable"));
    }
    let selector = meta.selector.clone();
    let (rebuilt, bytes) = build_model_preview(
        state,
        &manifest.asset_id,
        version,
        &selector,
        Some(force_fallback),
        Some(&format_id_from_family_or_manifest(manifest, meta)),
    )?;
    if rebuilt.preview_id != manifest.preview_id {
        return Err(crate::storage::db::internal_error(
            "model preview",
            "rebuilt model preview id does not match the stored manifest",
        ));
    }
    Ok(bytes)
}

fn format_id_from_family_or_manifest(
    manifest: &PreviewManifest,
    meta: &ModelPreviewMeta,
) -> String {
    let _ = (manifest, meta);
    // The family determines the descriptor lookup; actual format id is only
    // used for parser dispatch and is detected from the package files.
    String::new()
}

pub(crate) fn store_model_preview_index(
    state: &CoreState,
    manifest: &PreviewManifest,
    image_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|error| crate::storage::db::internal_error("manifest encode", error))?;
    let relative_path = crate::preview::preview_relative_path(&manifest.preview_id);
    let conn = state.db.lock();
    crate::storage::db::map_db(
        "model preview manifest index upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256, generated_at,
                manifest_json
             ) VALUES (?1, 'preview', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                output_kind = 'preview',
                asset_id = excluded.asset_id,
                version_id = excluded.version_id,
                processor_id = excluded.processor_id,
                processor_version = excluded.processor_version,
                relative_path = excluded.relative_path,
                content_sha256 = excluded.content_sha256,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            rusqlite::params![
                manifest.preview_id,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                image_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

pub(crate) fn write_model_preview_cache(
    state: &CoreState,
    manifest: &PreviewManifest,
    bytes: &[u8],
) -> Result<String, ApiError> {
    if crate::jobs::derived::derived_paused(state)? {
        return Err(
            ApiError::new(ErrorCode::Conflict, "derived processing is paused")
                .with_detail("reason", "derived_paused"),
        );
    }
    let image_sha256 = sha256_hex(bytes);
    write_preview_cache(state.library.root(), &manifest.preview_id, bytes)?;
    store_model_preview_index(state, manifest, &image_sha256, &now_rfc3339())?;
    Ok(image_sha256)
}

pub(crate) fn renderers_for_format(
    format: &crate::content::FormatDescriptor,
) -> Vec<shiori_api::ContentRendererInfo> {
    if format.asset_class != AssetClass::Model {
        return Vec::new();
    }
    let family = format_family(format.format_id).to_string();
    let mut out = Vec::new();
    if let Some(primary) = primary_renderer_for_family(&family) {
        out.push(shiori_api::ContentRendererInfo {
            id: primary.id,
            version: primary.version,
            asset_subtype: family.clone(),
            available: format.capabilities.preview && !renderer_disabled(),
            fallback: Some(RENDERER_TEXTURE_ID.to_string()),
        });
    }
    let fallback = texture_renderer();
    out.push(shiori_api::ContentRendererInfo {
        id: fallback.id,
        version: fallback.version,
        asset_subtype: family,
        available: true,
        fallback: None,
    });
    out
}
