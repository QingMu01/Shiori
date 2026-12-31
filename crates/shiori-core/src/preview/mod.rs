//! Deterministic preview manifests, cache keys, rendering and the
//! `previews.get` / `previews.read` methods (contract §8.16, §8.17, §9.3).

pub mod media;
pub mod processor;
pub mod thumbnail;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, BatchStatus, ErrorCode, FileRefView, FileRole, FrameMapView, FrameSelector,
    FrameStructureMode, Point, PreviewBackground, PreviewFrame, PreviewKind, PreviewManifest,
    PreviewReadParams, PreviewReadResult, PreviewsGetParams, Rect, SequenceView, Size,
    TechnicalFacts,
};

use crate::assets::{self, VersionRow};
use crate::preview::media::DecodedPixels;
use crate::preview::processor::{
    FrameLayoutInput, FramePreviewProcessor, LayoutRequest, RenderFrame, RenderRequest,
    RenderSource,
};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

#[derive(Debug, Clone)]
pub struct SequenceContext {
    pub name: String,
    pub frames: Vec<String>,
    pub fps: Option<f64>,
    pub frame_durations_ms: Option<Vec<u32>>,
    pub loop_play: bool,
}

impl From<&SequenceView> for SequenceContext {
    fn from(sequence: &SequenceView) -> Self {
        Self {
            name: sequence.name.clone(),
            frames: sequence.frames.clone(),
            fps: sequence.fps,
            frame_durations_ms: sequence.frame_durations_ms.clone(),
            loop_play: sequence.loop_play,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreviewFileInfo {
    pub role: FileRole,
    pub ordinal: u32,
    pub blob_sha256: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct PreviewFilePixels {
    pub info: PreviewFileInfo,
    pub pixels: Arc<DecodedPixels>,
}

#[derive(Debug, Clone)]
pub struct SelectedFrame {
    pub frame_key: String,
    pub empty: bool,
    pub source_file: FileRole,
    pub source_file_ordinal: u32,
    pub source_rect: Rect,
    pub rotated: Option<bool>,
    pub trim: Option<Rect>,
    pub source_size: Option<Size>,
    pub pivot: Option<Point>,
    pub time_ms: Option<f64>,
}

impl SelectedFrame {
    pub fn display_size(&self) -> Size {
        if let Some(size) = self.source_size {
            return size;
        }
        if self.rotated.unwrap_or(false) {
            Size {
                width: self.source_rect.height,
                height: self.source_rect.width,
            }
        } else {
            Size {
                width: self.source_rect.width,
                height: self.source_rect.height,
            }
        }
    }

    pub fn from_frame(frame: &shiori_api::FrameView, time_ms: Option<f64>) -> Self {
        Self {
            frame_key: frame.key.clone(),
            empty: frame.empty,
            source_file: frame.source_file,
            source_file_ordinal: frame.source_file_ordinal,
            source_rect: frame.rect,
            rotated: frame.rotated,
            trim: frame.trim,
            source_size: frame.source_size,
            pivot: frame.pivot,
            time_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreviewSelection {
    pub frames: Vec<SelectedFrame>,
    pub sequence: Option<SequenceContext>,
    pub manifest_sequence: Option<String>,
    pub columns: u32,
}

#[derive(Debug, Clone)]
pub struct DraftKey {
    pub draft_id: String,
    pub item_index: u32,
}

pub struct PreviewInput<'a> {
    pub asset_id: String,
    pub version_id: String,
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub sequence: Option<SequenceContext>,
    pub manifest_sequence: Option<String>,
    pub frames: Vec<SelectedFrame>,
    pub columns: u32,
    pub processor: Arc<dyn FramePreviewProcessor>,
    pub draft: Option<DraftKey>,
    pub files: &'a [PreviewFilePixels],
}

pub struct PreviewIdentityInput<'a> {
    pub asset_id: &'a str,
    pub version_id: &'a str,
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub sequence: Option<&'a SequenceContext>,
    pub frames: &'a [SelectedFrame],
    pub columns: u32,
    pub processor: &'a Arc<dyn FramePreviewProcessor>,
    pub draft: Option<&'a DraftKey>,
    pub files: &'a [PreviewFileInfo],
}

pub struct PreviewIdentity {
    pub preview_id: String,
    pub width: u32,
    pub height: u32,
    pub layout: crate::preview::processor::PreviewLayout,
}

pub struct PreviewPlan {
    pub manifest: PreviewManifest,
    pub processor: Arc<dyn FramePreviewProcessor>,
    pub background: PreviewBackground,
    pub kind: PreviewKind,
    layout_width: u32,
    layout_height: u32,
    layout_frames: Vec<Rect>,
}

pub fn background_as_str(background: PreviewBackground) -> &'static str {
    match background {
        PreviewBackground::Checkerboard => "checkerboard",
        PreviewBackground::Light => "light",
        PreviewBackground::Dark => "dark",
    }
}

fn preview_kind_as_str(kind: PreviewKind) -> &'static str {
    crate::preview::processor::kind_as_str(kind)
}

/// Computes the deterministic preview id from a canonical cache-key JSON.
pub fn preview_id_from_key(prefix: &str, cache_key: &Value) -> String {
    let canonical = crate::storage::store::canonical_json(cache_key);
    let hash = sha256_hex(canonical.as_bytes());
    format!("{prefix}{}", &hash[..32])
}

/// SHA-256 of raw straight-alpha RGBA8 pixels in `rect` (row-major).
pub fn crop_rgba_sha256(
    rgba: &[u8],
    source_width: u32,
    source_height: u32,
    rect: Rect,
) -> Result<String, ApiError> {
    let end_x = rect.x.saturating_add(rect.width);
    let end_y = rect.y.saturating_add(rect.height);
    if end_x > source_width || end_y > source_height {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview frame rect is outside source bounds",
        ));
    }
    let needed = (source_width as usize) * (source_height as usize) * 4;
    if rgba.len() < needed {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "source pixel buffer is truncated",
        ));
    }
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    for row in 0..rect.height {
        let start = (((rect.y + row) as usize) * (source_width as usize) + rect.x as usize) * 4;
        let len = rect.width as usize * 4;
        hasher.update(&rgba[start..start + len]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn frame_fingerprint(
    source_blob_sha256: &str,
    version_id: &str,
    frame: &SelectedFrame,
    sequence: Option<&SequenceContext>,
) -> String {
    let sequence_name = sequence.map(|seq| seq.name.as_str()).unwrap_or("-");
    let sequence_frames = sequence
        .map(|seq| seq.frames.join(","))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "-".to_string());
    let timing = match sequence {
        Some(seq) => {
            if let Some(fps) = seq.fps {
                format!("{fps:.3}")
            } else if let Some(durations) = &seq.frame_durations_ms {
                format!(
                    "ms={}",
                    durations
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            } else {
                "-".to_string()
            }
        }
        None => "-".to_string(),
    };
    let loop_text = match sequence {
        Some(seq) if seq.loop_play => "true".to_string(),
        Some(_) => "false".to_string(),
        None => "-".to_string(),
    };
    let mut text = format!(
        "shiori-frame-fingerprint-v1\n{source_blob_sha256}\n{version_id}\n{}\nx={};y={};width={};height={}\n{sequence_name}\n{sequence_frames}\n{timing}\n{loop_text}",
        frame.frame_key,
        frame.source_rect.x,
        frame.source_rect.y,
        frame.source_rect.width,
        frame.source_rect.height
    );
    if let Some(rotated) = frame.rotated.filter(|value| *value) {
        text.push_str(&format!("\nrotated={rotated}"));
    }
    if let Some(trim) = frame.trim {
        text.push_str(&format!(
            "\ntrim=x={};y={};width={};height={}",
            trim.x, trim.y, trim.width, trim.height
        ));
    }
    if let Some(size) = frame.source_size {
        text.push_str(&format!(
            "\nsource_size=width={};height={}",
            size.width, size.height
        ));
    }
    if let Some(pivot) = frame.pivot {
        text.push_str(&format!("\npivot=x={};y={}", pivot.x, pivot.y));
    }
    if frame.source_file_ordinal != 0 {
        text.push_str(&format!(
            "\nsource_file_ordinal={}",
            frame.source_file_ordinal
        ));
    }
    format!("fp1_{}", sha256_hex(text.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
fn build_cache_key_parts(
    processor_id: &str,
    processor_version: &str,
    kind: PreviewKind,
    background: PreviewBackground,
    asset_id: &str,
    version_id: &str,
    files: &[PreviewFileInfo],
    frames: &[SelectedFrame],
    sequence: Option<&SequenceContext>,
    columns: u32,
    layout: &crate::preview::processor::LayoutParams,
    draft: Option<&DraftKey>,
) -> Value {
    let primary = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .or_else(|| files.first());
    let blob_sha256 = primary
        .map(|file| file.blob_sha256.clone())
        .unwrap_or_default();
    let source_width = primary.map(|file| file.width).unwrap_or(0);
    let source_height = primary.map(|file| file.height).unwrap_or(0);
    let frames: Vec<Value> = frames
        .iter()
        .map(|frame| {
            let mut value = json!({
                "empty": frame.empty,
                "frame_key": frame.frame_key,
                "rect": {
                    "x": frame.source_rect.x,
                    "y": frame.source_rect.y,
                    "width": frame.source_rect.width,
                    "height": frame.source_rect.height,
                },
            });
            if let Some(object) = value.as_object_mut() {
                if frame.source_file != FileRole::Primary {
                    object.insert(
                        "source_file".to_string(),
                        json!(assets::role_as_str(frame.source_file)),
                    );
                }
                if frame.source_file_ordinal != 0 {
                    object.insert(
                        "source_file_ordinal".to_string(),
                        json!(frame.source_file_ordinal),
                    );
                }
                if let Some(rotated) = frame.rotated.filter(|value| *value) {
                    object.insert("rotated".to_string(), json!(rotated));
                }
                if let Some(trim) = frame.trim {
                    object.insert(
                        "trim".to_string(),
                        json!({"x": trim.x, "y": trim.y, "width": trim.width, "height": trim.height}),
                    );
                }
                if let Some(size) = frame.source_size {
                    object.insert(
                        "source_size".to_string(),
                        json!({"width": size.width, "height": size.height}),
                    );
                }
                if let Some(pivot) = frame.pivot {
                    object.insert("pivot".to_string(), json!({"x": pivot.x, "y": pivot.y}));
                }
            }
            value
        })
        .collect();
    let sequence = match sequence {
        Some(seq) => json!({
            "name": seq.name,
            "frames": seq.frames,
            "fps": seq.fps,
            "frame_durations_ms": seq.frame_durations_ms,
            "loop": seq.loop_play,
        }),
        None => Value::Null,
    };
    let mut key = json!({
        "processor": {
            "id": processor_id,
            "version": processor_version,
        },
        "preview_kind": preview_kind_as_str(kind),
        "background": background_as_str(background),
        "asset_id": asset_id,
        "version_id": version_id,
        "blob_sha256": blob_sha256,
        "source_width": source_width,
        "source_height": source_height,
        "frames": frames,
        "sequence": sequence,
        "columns": columns,
        "margin": layout.margin,
        "gap": layout.gap,
        "label_height": layout.label_height,
    });
    if let Some(object) = key.as_object_mut() {
        if files.len() > 1 {
            let list: Vec<Value> = files
                .iter()
                .map(|file| {
                    let mut entry = json!({
                        "role": assets::role_as_str(file.role),
                        "blob_sha256": file.blob_sha256,
                        "width": file.width,
                        "height": file.height,
                    });
                    if file.ordinal != 0
                        && let Some(object) = entry.as_object_mut()
                    {
                        object.insert("ordinal".to_string(), json!(file.ordinal));
                    }
                    entry
                })
                .collect();
            object.insert("files".to_string(), json!(list));
        }
        if let Some(draft) = draft {
            object.insert("draft_id".to_string(), json!(draft.draft_id));
            object.insert("item_index".to_string(), json!(draft.item_index));
        }
    }
    key
}

fn file_infos(files: &[PreviewFilePixels]) -> Vec<PreviewFileInfo> {
    files.iter().map(|file| file.info.clone()).collect()
}

fn build_cache_key(
    input: &PreviewInput<'_>,
    layout: &crate::preview::processor::LayoutParams,
) -> Value {
    let infos = file_infos(input.files);
    build_cache_key_parts(
        &input.processor.descriptor().id,
        &input.processor.descriptor().version,
        input.kind,
        input.background,
        &input.asset_id,
        &input.version_id,
        &infos,
        &input.frames,
        input.sequence.as_ref(),
        input.columns,
        layout,
        input.draft.as_ref(),
    )
}

pub(crate) fn layout_request_for(
    kind: PreviewKind,
    background: PreviewBackground,
    columns: u32,
    frames: &[SelectedFrame],
) -> LayoutRequest {
    LayoutRequest {
        kind,
        background,
        columns,
        frames: frames
            .iter()
            .map(|frame| FrameLayoutInput {
                frame_key: frame.frame_key.clone(),
                empty: frame.empty,
                source_rect: frame.source_rect,
                display_size: frame.display_size(),
            })
            .collect(),
    }
}

/// Computes the deterministic preview id, layout and geometry without decoding
/// source pixels. Used by search cards when preview caching is paused.
pub fn preview_identity(input: &PreviewIdentityInput<'_>) -> Result<PreviewIdentity, ApiError> {
    let descriptor = input.processor.descriptor();
    if !descriptor.supports(input.kind) {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "preview processor does not support this preview kind",
        )
        .with_detail("reason", "unsupported_preview_kind")
        .with_detail("kind", preview_kind_as_str(input.kind)));
    }
    let layout_request =
        layout_request_for(input.kind, input.background, input.columns, input.frames);
    let layout = input.processor.layout(&layout_request)?;
    if layout.frames.len() != input.frames.len() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview processor returned an invalid frame layout",
        ));
    }
    let cache_key = build_cache_key_parts(
        &descriptor.id,
        &descriptor.version,
        input.kind,
        input.background,
        input.asset_id,
        input.version_id,
        input.files,
        input.frames,
        input.sequence,
        input.columns,
        &descriptor.layout,
        input.draft,
    );
    let prefix = if input.draft.is_some() { "dpv_" } else { "pv_" };
    Ok(PreviewIdentity {
        preview_id: preview_id_from_key(prefix, &cache_key),
        width: layout.width,
        height: layout.height,
        layout,
    })
}

/// Renders one frame's straight-alpha RGBA8 display canvas of size `U`,
/// using transparent pixels for confirmed empty frames (contract §9.3).
pub fn render_frame_canvas(
    file: &PreviewFilePixels,
    frame: &SelectedFrame,
) -> Result<Vec<u8>, ApiError> {
    let display = frame.display_size();
    if frame.empty {
        return Ok(vec![
            0u8;
            (display.width as usize)
                .saturating_mul(display.height as usize)
                .saturating_mul(4)
        ]);
    }
    if file.info.role != frame.source_file || file.info.ordinal != frame.source_file_ordinal {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview frame references a mismatched source file",
        ));
    }
    crate::preview::processor::compose_frame_pixels(
        &file.pixels.rgba,
        file.pixels.width,
        file.pixels.height,
        frame.source_rect,
        frame.rotated.unwrap_or(false),
        frame.trim,
        display.width,
        display.height,
    )
}

/// Builds the deterministic manifest (including pixel digests and
/// fingerprints) without encoding a PNG.
pub fn plan_preview(input: &PreviewInput<'_>) -> Result<PreviewPlan, ApiError> {
    let descriptor = input.processor.descriptor();
    if !descriptor.supports(input.kind) {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "preview processor does not support this preview kind",
        )
        .with_detail("reason", "unsupported_preview_kind")
        .with_detail("kind", preview_kind_as_str(input.kind)));
    }
    let layout_request =
        layout_request_for(input.kind, input.background, input.columns, &input.frames);
    let layout = input.processor.layout(&layout_request)?;
    if layout.frames.len() != input.frames.len() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview processor returned an invalid frame layout",
        ));
    }
    let cache_key = build_cache_key(input, &descriptor.layout);
    let prefix = if input.draft.is_some() { "dpv_" } else { "pv_" };
    let preview_id = preview_id_from_key(prefix, &cache_key);
    let fingerprint_version = if input.draft.is_some() {
        "draft".to_string()
    } else {
        input.version_id.clone()
    };
    let mut frames = Vec::with_capacity(input.frames.len());
    for (index, frame) in input.frames.iter().enumerate() {
        let file = input
            .files
            .iter()
            .find(|file| {
                file.info.role == frame.source_file
                    && file.info.ordinal == frame.source_file_ordinal
            })
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::Internal,
                    "preview frame references a missing source file",
                )
            })?;
        let canvas = render_frame_canvas(file, frame)?;
        let pixel_sha256 = sha256_hex(&canvas);
        let fingerprint = frame_fingerprint(
            &file.info.blob_sha256,
            &fingerprint_version,
            frame,
            input.sequence.as_ref(),
        );
        frames.push(PreviewFrame {
            index: index as u32,
            label: index as u32 + 1,
            frame_key: frame.frame_key.clone(),
            empty: frame.empty,
            time_ms: frame.time_ms,
            source_rect: frame.source_rect,
            preview_rect: layout.frames[index],
            fingerprint,
            pixel_sha256,
            source_file: Some(frame.source_file),
            source_file_ordinal: frame.source_file_ordinal,
            rotated: frame.rotated.filter(|value| *value),
            trim: frame.trim,
            source_size: frame.source_size,
            pivot: frame.pivot,
            target_time: None,
            target_time_ms: None,
            source_pts_ticks: None,
            source_pts_time_base: None,
            source_frame_key: None,
            decode_index: None,
        });
    }
    let manifest = PreviewManifest {
        preview_id,
        kind: input.kind,
        asset_id: input.asset_id.clone(),
        version_id: input.version_id.clone(),
        sequence: input.manifest_sequence.clone(),
        background: input.background,
        width: layout.width,
        height: layout.height,
        processor: descriptor.reference(),
        frames,
        timed: None,
        model: None,
    };
    Ok(PreviewPlan {
        manifest,
        processor: input.processor.clone(),
        background: input.background,
        kind: input.kind,
        layout_width: layout.width,
        layout_height: layout.height,
        layout_frames: layout.frames,
    })
}

fn render_frames_from_manifest(manifest: &PreviewManifest) -> Vec<RenderFrame> {
    manifest
        .frames
        .iter()
        .map(|frame| RenderFrame {
            label: frame.label,
            empty: frame.empty,
            source_file: frame.source_file.unwrap_or(FileRole::Primary),
            source_file_ordinal: frame.source_file_ordinal,
            source_rect: frame.source_rect,
            preview_rect: frame.preview_rect,
            rotated: frame.rotated.unwrap_or(false),
            trim: frame.trim,
        })
        .collect()
}

fn render_sources(files: &[PreviewFilePixels]) -> Vec<RenderSource<'_>> {
    files
        .iter()
        .map(|file| RenderSource {
            role: file.info.role,
            ordinal: file.info.ordinal,
            width: file.pixels.width,
            height: file.pixels.height,
            rgba: &file.pixels.rgba,
        })
        .collect()
}

pub fn render_plan_png(
    plan: &PreviewPlan,
    files: &[PreviewFilePixels],
) -> Result<Vec<u8>, ApiError> {
    let layout = crate::preview::processor::PreviewLayout {
        width: plan.layout_width,
        height: plan.layout_height,
        frames: plan.layout_frames.clone(),
    };
    let frames = render_frames_from_manifest(&plan.manifest);
    let request = RenderRequest {
        kind: plan.kind,
        background: plan.background,
        layout: &layout,
        frames,
        sources: render_sources(files),
    };
    plan.processor.render_png(&request)
}

/// Re-renders a stored manifest with the exact processor identity recorded in
/// the manifest (used when derived PNG files are missing).
pub fn render_manifest_png(
    manifest: &PreviewManifest,
    files: &[PreviewFilePixels],
) -> Result<Vec<u8>, ApiError> {
    let processor = crate::preview::processor::find_processor(
        &manifest.processor.id,
        &manifest.processor.version,
    )
    .ok_or_else(|| {
        crate::preview::processor::processor_unavailable_error(
            &manifest.processor.id,
            &manifest.processor.version,
        )
    })?;
    let layout = crate::preview::processor::PreviewLayout {
        width: manifest.width,
        height: manifest.height,
        frames: manifest
            .frames
            .iter()
            .map(|frame| frame.preview_rect)
            .collect(),
    };
    let request = RenderRequest {
        kind: manifest.kind,
        background: manifest.background,
        layout: &layout,
        frames: render_frames_from_manifest(manifest),
        sources: render_sources(files),
    };
    processor.render_png(&request)
}

pub fn preview_relative_path(preview_id: &str) -> String {
    format!("derived/previews/{preview_id}.png")
}

pub fn preview_file_path(library_root: &Path, preview_id: &str) -> PathBuf {
    library_root
        .join("derived")
        .join("previews")
        .join(format!("{preview_id}.png"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewIdKind {
    Committed,
    Draft,
}

/// Validates the preview_id prefix and hex payload to keep derived cache paths
/// safe from traversal.
pub fn validate_preview_id(preview_id: &str) -> Option<PreviewIdKind> {
    let (kind, rest) = if let Some(rest) = preview_id.strip_prefix("pv_") {
        (PreviewIdKind::Committed, rest)
    } else {
        let rest = preview_id.strip_prefix("dpv_")?;
        (PreviewIdKind::Draft, rest)
    };
    if rest.len() == 32
        && rest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Some(kind)
    } else {
        None
    }
}

pub fn write_preview_cache(
    library_root: &Path,
    preview_id: &str,
    bytes: &[u8],
) -> Result<(), ApiError> {
    if validate_preview_id(preview_id).is_none() {
        return Err(ApiError::new(ErrorCode::Internal, "invalid preview id"));
    }
    let target = preview_file_path(library_root, preview_id);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            crate::storage::db::internal_error("preview directory create", error)
        })?;
    }
    crate::storage::fsutil::write_atomic_private(&target, bytes)
        .map_err(|error| crate::storage::db::internal_error("preview cache write", error))
}

fn resolve_default_sequence<'a>(
    sequences: &'a [SequenceView],
    default_sequence: Option<&str>,
) -> Option<&'a SequenceView> {
    if let Some(name) = default_sequence
        && let Some(found) = sequences.iter().find(|seq| seq.name == name)
    {
        return Some(found);
    }
    sequences
        .iter()
        .find(|seq| seq.name == "default")
        .or_else(|| sequences.first())
}

fn find_sequence<'a>(sequences: &'a [SequenceView], name: &str) -> Option<&'a SequenceView> {
    sequences.iter().find(|seq| seq.name == name)
}

/// Start time in milliseconds of the frame at `position` in a sequence,
/// using the §9.3 formula. Returns `None` when the sequence has no timing.
pub fn playback_time_ms(sequence: &SequenceView, position: usize) -> Option<f64> {
    if let Some(durations) = &sequence.frame_durations_ms {
        let sum: u64 = durations
            .iter()
            .take(position)
            .map(|duration| *duration as u64)
            .sum();
        return Some(sum as f64);
    }
    let fps = sequence.fps?;
    if fps > 0.0 {
        Some(position as f64 * 1000.0 / fps)
    } else {
        Some(0.0)
    }
}

/// Duration in milliseconds of the frame at `position` in a sequence.
pub fn playback_duration_ms(sequence: &SequenceView, position: usize) -> Option<f64> {
    if let Some(durations) = &sequence.frame_durations_ms {
        return durations.get(position).map(|duration| *duration as f64);
    }
    let fps = sequence.fps?;
    if fps > 0.0 {
        Some(1000.0 / fps)
    } else {
        Some(0.0)
    }
}

fn playback_frames(
    sequence: &SequenceView,
    frame_map: &FrameMapView,
) -> Result<Vec<SelectedFrame>, ApiError> {
    let mut result = Vec::with_capacity(sequence.frames.len());
    for (position, key) in sequence.frames.iter().enumerate() {
        let Some(frame) = frame_map.frames.iter().find(|frame| &frame.key == key) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "sequence references an unknown frame key",
            ));
        };
        let time_ms = playback_time_ms(sequence, position);
        result.push(SelectedFrame::from_frame(frame, time_ms));
    }
    Ok(result)
}

fn slots_frames(frame_map: &FrameMapView) -> Vec<SelectedFrame> {
    frame_map
        .frames
        .iter()
        .map(|frame| SelectedFrame::from_frame(frame, None))
        .collect()
}

fn load_derived_representative_frame(
    conn: &rusqlite::Connection,
    version_id: &str,
) -> Result<Option<String>, ApiError> {
    let raw: Option<String> = crate::storage::db::map_db(
        "derived representative frame read",
        conn.query_row(
            "SELECT manifest_json FROM derived_outputs
             WHERE version_id = ?1 AND output_kind = 'version_stats'
               AND processor_id = ?2 AND processor_version = ?3
               AND manifest_json IS NOT NULL
             ORDER BY generated_at DESC, cache_key DESC
             LIMIT 1",
            params![
                version_id,
                crate::jobs::derived::PROCESSOR_ID,
                crate::jobs::derived::PROCESSOR_VERSION,
            ],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    Ok(value
        .get("derived")
        .and_then(|derived| derived.get("representative_frame"))
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .map(str::to_string))
}

/// Resolves the fallback chain for `frame_selector = representative`: derived
/// representative frame, first non-empty frame of the default sequence, first
/// non-empty frame of the FrameMap, then `f00` or the first frame key.
fn resolve_representative_frame_key(
    state: &CoreState,
    version: &VersionRow,
) -> Result<Option<String>, ApiError> {
    let frames = &version.frame_map.frames;
    if frames.is_empty() {
        return Ok(None);
    }
    let is_non_empty = |key: &str| {
        frames
            .iter()
            .find(|frame| frame.key == key)
            .is_some_and(|frame| !frame.empty)
    };
    let derived = {
        let conn = state.db.lock();
        load_derived_representative_frame(&conn, &version.version_id)?
    };
    if let Some(key) = derived
        && is_non_empty(&key)
    {
        return Ok(Some(key));
    }
    if let Some(sequence) =
        resolve_default_sequence(&version.sequences, version.default_sequence.as_deref())
        && let Some(key) = sequence.frames.iter().find(|key| is_non_empty(key))
    {
        return Ok(Some(key.clone()));
    }
    if let Some(frame) = frames.iter().find(|frame| !frame.empty) {
        return Ok(Some(frame.key.clone()));
    }
    if let Some(frame) = frames.iter().find(|frame| frame.key == "f00") {
        return Ok(Some(frame.key.clone()));
    }
    Ok(frames.first().map(|frame| frame.key.clone()))
}

/// Resolves preview frame selection and validates parameter combinations per
/// contract §8.16.
pub fn select_frames(
    frame_map: &FrameMapView,
    sequences: &[SequenceView],
    default_sequence: Option<&str>,
    kind: PreviewKind,
    sequence_param: Option<&str>,
    frame_key: Option<&str>,
    columns_param: Option<u32>,
) -> Result<PreviewSelection, ApiError> {
    match kind {
        PreviewKind::Frame => {
            if sequence_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "sequence is not allowed for frame previews",
                )
                .with_detail("field", "sequence")
                .with_detail("reason", "sequence_not_allowed"));
            }
            if columns_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "columns is not allowed for frame previews",
                )
                .with_detail("field", "columns")
                .with_detail("reason", "columns_not_allowed"));
            }
            let key = match frame_key {
                Some(key) => key.to_string(),
                None if frame_map.mode == FrameStructureMode::Single => "f00".to_string(),
                None => {
                    return Err(ApiError::new(
                        ErrorCode::InvalidRequest,
                        "frame_key is required for non-single frame previews",
                    )
                    .with_detail("field", "frame_key")
                    .with_detail("reason", "frame_key_required"));
                }
            };
            let Some(frame) = frame_map.frames.iter().find(|frame| frame.key == key) else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            Ok(PreviewSelection {
                frames: vec![SelectedFrame::from_frame(frame, None)],
                sequence: None,
                manifest_sequence: None,
                columns: 1,
            })
        }
        PreviewKind::SlotOverlay => {
            if sequence_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "sequence is not allowed for slot_overlay previews",
                )
                .with_detail("field", "sequence")
                .with_detail("reason", "sequence_not_allowed"));
            }
            if frame_key.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "frame_key is not allowed for slot_overlay previews",
                )
                .with_detail("field", "frame_key")
                .with_detail("reason", "frame_key_not_allowed"));
            }
            let columns = match columns_param {
                Some(columns) => validate_columns(columns)?,
                None => match &frame_map.grid {
                    Some(grid) => grid.columns.max(1),
                    None => (frame_map.frames.len() as u32).clamp(1, 4),
                },
            };
            Ok(PreviewSelection {
                frames: slots_frames(frame_map),
                sequence: None,
                manifest_sequence: None,
                columns,
            })
        }
        PreviewKind::Filmstrip => {
            if frame_key.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "frame_key is not allowed for filmstrip previews",
                )
                .with_detail("field", "frame_key")
                .with_detail("reason", "frame_key_not_allowed"));
            }
            if columns_param.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "columns is not allowed for filmstrip previews",
                )
                .with_detail("field", "columns")
                .with_detail("reason", "columns_not_allowed"));
            }
            let sequence = match sequence_param {
                Some(name) => find_sequence(sequences, name)
                    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
                None => resolve_default_sequence(sequences, default_sequence).ok_or_else(|| {
                    ApiError::new(
                        ErrorCode::InvalidRequest,
                        "filmstrip requires a resolvable sequence",
                    )
                    .with_detail("field", "sequence")
                    .with_detail("reason", "sequence_required")
                })?,
            };
            let frames = playback_frames(sequence, frame_map)?;
            let columns = frames.len().max(1) as u32;
            Ok(PreviewSelection {
                frames,
                sequence: Some(SequenceContext::from(sequence)),
                manifest_sequence: Some(sequence.name.clone()),
                columns,
            })
        }
        PreviewKind::ContactSheet => {
            if frame_key.is_some() {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "frame_key is not allowed for contact_sheet previews",
                )
                .with_detail("field", "frame_key")
                .with_detail("reason", "frame_key_not_allowed"));
            }
            let columns = match columns_param {
                Some(columns) => validate_columns(columns)?,
                None => 4,
            };
            let selected = match sequence_param {
                Some(name) => Some(
                    find_sequence(sequences, name)
                        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
                ),
                None => resolve_default_sequence(sequences, default_sequence),
            };
            match selected {
                Some(sequence) => {
                    let frames = playback_frames(sequence, frame_map)?;
                    Ok(PreviewSelection {
                        frames,
                        sequence: Some(SequenceContext::from(sequence)),
                        manifest_sequence: Some(sequence.name.clone()),
                        columns,
                    })
                }
                None => Ok(PreviewSelection {
                    frames: slots_frames(frame_map),
                    sequence: None,
                    manifest_sequence: None,
                    columns,
                }),
            }
        }
    }
}

fn validate_columns(columns: u32) -> Result<u32, ApiError> {
    if !(1..=16).contains(&columns) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "columns must be between 1 and 16",
        )
        .with_detail("field", "columns")
        .with_detail("reason", "out_of_range")
        .with_detail("min", 1)
        .with_detail("max", 16));
    }
    Ok(columns)
}

fn load_blob_pixels(
    library_root: &Path,
    blob_sha256: &str,
    expected_width: u32,
    expected_height: u32,
) -> Result<DecodedPixels, ApiError> {
    let path = crate::storage::blob::blob_path(library_root, blob_sha256);
    let pixels = crate::preview::media::decode_blob_image(&path)?;
    if pixels.width != expected_width || pixels.height != expected_height {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "blob dimensions do not match version technical facts",
        ));
    }
    Ok(pixels)
}

pub fn file_ref_facts<'a>(
    version: &'a VersionRow,
    file_ref: &'a FileRefView,
) -> Option<&'a TechnicalFacts> {
    file_ref.technical_facts.as_ref().or_else(|| {
        (file_ref.role == FileRole::Primary && file_ref.ordinal == 0)
            .then_some(&version.technical_facts)
    })
}

pub fn version_preview_file_infos(version: &VersionRow) -> Result<Vec<PreviewFileInfo>, ApiError> {
    let mut infos = Vec::with_capacity(version.file_refs.len());
    let mut has_primary = false;
    for file_ref in &version.file_refs {
        if file_ref.role == FileRole::Primary {
            has_primary = true;
        }
        let Some(facts) = file_ref_facts(version, file_ref) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "file ref is missing technical facts",
            ));
        };
        // Non-raster package files (descriptors, manifests, ...) are not
        // decoded for frame previews; only still-image pages/textures participate.
        if !crate::content::is_still_image_mime(&file_ref.mime)
            && !crate::content::is_still_image_mime(&facts.mime)
        {
            continue;
        }
        infos.push(PreviewFileInfo {
            role: file_ref.role,
            ordinal: file_ref.ordinal,
            blob_sha256: file_ref.blob_sha256.clone(),
            width: facts.source_width,
            height: facts.source_height,
        });
    }
    if !has_primary {
        return Err(not_found());
    }
    Ok(infos)
}

pub fn load_version_preview_files(
    library_root: &Path,
    version: &VersionRow,
) -> Result<Vec<PreviewFilePixels>, ApiError> {
    let infos = version_preview_file_infos(version)?;
    let mut files = Vec::with_capacity(infos.len());
    for info in infos {
        let pixels = load_blob_pixels(library_root, &info.blob_sha256, info.width, info.height)?;
        files.push(PreviewFilePixels {
            info,
            pixels: Arc::new(pixels),
        });
    }
    Ok(files)
}

fn preview_unsupported_kind(kind: PreviewKind) -> ApiError {
    ApiError::new(ErrorCode::UnsupportedType, "unsupported preview kind")
        .with_detail("kind", preview_kind_as_str(kind))
}

// ---------------------------------------------------------------------------
// previews.get
// ---------------------------------------------------------------------------

pub(crate) fn get(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match get_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

struct LoadedPreviewSource {
    asset_id: String,
    asset_class: shiori_api::AssetClass,
    capability: Option<shiori_api::ContentCapabilityView>,
    version: VersionRow,
}

fn get_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: PreviewsGetParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    if let Some(version_id) = &parsed.version_id
        && version_id.is_empty()
    {
        return Err(
            crate::process::params::invalid_params("version_id must not be empty")
                .with_detail("field", "version_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let background = parsed.background.unwrap_or(PreviewBackground::Checkerboard);
    let source: LoadedPreviewSource = {
        let conn = state.db.lock();
        let Some(asset) = crate::assets::load_asset(&conn, &parsed.asset_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        };
        if asset.lifecycle == shiori_api::LifecycleState::Purged {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let version_id = match &parsed.version_id {
            Some(id) => id.clone(),
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
        };
        let Some(version) = crate::assets::load_version(&conn, &version_id)? else {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        };
        if version.asset_id != asset.asset_id {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        if !version
            .file_refs
            .iter()
            .any(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
        {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let capability = crate::content::load_profile_view(&conn, &version.version_id)?
            .map(|stored| crate::content::capability_for_stored(&stored));
        LoadedPreviewSource {
            asset_id: asset.asset_id.clone(),
            asset_class: asset.asset_class,
            capability,
            version,
        }
    };
    if source.version.frame_map.mode == shiori_api::FrameStructureMode::None
        || source.version.frame_map.frames.is_empty()
    {
        let preview_method = if source.asset_class == shiori_api::AssetClass::TimedMedia {
            "previews.timed"
        } else if source.asset_class == shiori_api::AssetClass::Model {
            "previews.model"
        } else {
            "content.preview"
        };
        let mut details = serde_json::Map::new();
        details.insert(
            "reason".to_string(),
            serde_json::json!("unsupported_asset_class"),
        );
        details.insert(
            "asset_class".to_string(),
            serde_json::json!(crate::assets::asset_class_as_str(source.asset_class)),
        );
        details.insert(
            "preview_method".to_string(),
            serde_json::json!(preview_method),
        );
        if let Some(capability) = source.capability {
            details.insert(
                "capability".to_string(),
                serde_json::to_value(capability).unwrap_or(serde_json::Value::Null),
            );
        }
        let message = if preview_method == "previews.timed" {
            "previews.get is only supported for frame assets; use previews.timed"
        } else if preview_method == "previews.model" {
            "previews.get is only supported for frame assets; use previews.model"
        } else {
            "previews.get is only supported for frame assets; use content.preview"
        };
        let mut error = shiori_api::ApiError::new(shiori_api::ErrorCode::UnsupportedType, message)
            .with_detail("reason", "unsupported_asset_class")
            .with_detail(
                "asset_class",
                crate::assets::asset_class_as_str(source.asset_class),
            )
            .with_detail("preview_method", preview_method);
        if let Some(capability) = details.get("capability") {
            error = error.with_detail("capability", capability.clone());
        }
        return Err(error);
    }
    let manifest = build_manifest(
        state,
        &source.asset_id,
        &source.version,
        PreviewRequest {
            kind: parsed.kind,
            background,
            sequence: parsed.sequence.as_deref(),
            frame_key: parsed.frame_key.as_deref(),
            frame_selector: parsed.frame_selector,
            columns: parsed.columns,
        },
    )?;
    serde_json::to_value(&manifest)
        .map_err(|error| crate::storage::db::internal_error("manifest encode", error))
}

/// Parameters shared by `previews.get` and `candidates.preview`.
pub(crate) struct PreviewRequest<'a> {
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub sequence: Option<&'a str>,
    pub frame_key: Option<&'a str>,
    pub frame_selector: Option<FrameSelector>,
    pub columns: Option<u32>,
}

/// Generates a preview manifest for an already-resolved asset version without
/// performing authentication or resource lookup. Used by `previews.get` and
/// `candidates.preview` so both share identical rendering and cache keys.
pub(crate) fn build_manifest(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    request: PreviewRequest<'_>,
) -> Result<PreviewManifest, ApiError> {
    if !version
        .file_refs
        .iter()
        .any(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
    {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    if request.frame_selector.is_some() {
        if request.kind != PreviewKind::Frame {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "frame_selector is only allowed for frame previews",
            )
            .with_detail("field", "frame_selector")
            .with_detail("reason", "frame_selector_not_allowed"));
        }
        if request.frame_key.is_some() {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "frame_key and frame_selector are mutually exclusive",
            )
            .with_detail("field", "frame_selector")
            .with_detail("reason", "frame_selector_conflict"));
        }
    }
    let resolved_frame_key = match (request.frame_key, request.frame_selector) {
        (Some(key), _) => Some(key.to_string()),
        (None, Some(FrameSelector::Representative)) => {
            resolve_representative_frame_key(state, version)?
        }
        (None, None) => None,
    };
    let selection = select_frames(
        &version.frame_map,
        &version.sequences,
        version.default_sequence.as_deref(),
        request.kind,
        request.sequence,
        resolved_frame_key.as_deref(),
        request.columns,
    )?;
    let processor = crate::preview::processor::selected_processor(request.kind)?;
    if selection.frames.is_empty() {
        return Err(preview_unsupported_kind(request.kind));
    }
    let files = load_version_preview_files(state.library.root(), version)?;
    let input = PreviewInput {
        asset_id: asset_id.to_string(),
        version_id: version.version_id.clone(),
        kind: request.kind,
        background: request.background,
        sequence: selection.sequence,
        manifest_sequence: selection.manifest_sequence,
        frames: selection.frames,
        columns: selection.columns,
        processor,
        draft: None,
        files: &files,
    };
    let plan = plan_preview(&input)?;
    let manifest = plan.manifest;
    // Record the manifest index in the derived layer so previews.read can
    // resolve the id without regenerating the manifest first.
    {
        let now_text = now_rfc3339();
        let conn = state.db.lock();
        let relative_path = preview_relative_path(&manifest.preview_id);
        let manifest_json = serde_json::to_string(&manifest)
            .map_err(|error| crate::storage::db::internal_error("manifest encode", error))?;
        crate::storage::db::map_db(
            "preview manifest index upsert",
            conn.execute(
                "INSERT INTO derived_outputs(
                    cache_key, output_kind, asset_id, version_id, processor_id,
                    processor_version, relative_path, content_sha256, generated_at,
                    manifest_json
                 ) VALUES (?1, 'preview', ?2, ?3, ?4, ?5, ?6, '', ?7, ?8)
                 ON CONFLICT(cache_key) DO UPDATE SET
                    output_kind = 'preview',
                    asset_id = excluded.asset_id,
                    version_id = excluded.version_id,
                    processor_id = excluded.processor_id,
                    processor_version = excluded.processor_version,
                    relative_path = excluded.relative_path,
                    manifest_json = excluded.manifest_json",
                params![
                    manifest.preview_id,
                    manifest.asset_id,
                    manifest.version_id,
                    manifest.processor.id,
                    manifest.processor.version,
                    relative_path,
                    now_text,
                    manifest_json,
                ],
            ),
        )?;
    }
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// previews.read
// ---------------------------------------------------------------------------

pub(crate) fn read(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    match read_inner(state, auth, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

fn draft_expired_error() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found").with_detail("reason", "draft_expired")
}

fn derived_paused_error(preview_id: &str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, "derived processing is paused")
        .with_detail("reason", "derived_paused")
        .with_detail("preview_id", preview_id)
}

fn read_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: PreviewReadParams = crate::process::params::deserialize(values)?;
    let Some(kind) = validate_preview_id(&parsed.preview_id) else {
        return Err(
            crate::process::params::invalid_params("preview_id is not a valid preview id")
                .with_detail("field", "preview_id")
                .with_detail("reason", "invalid_preview_id"),
        );
    };
    let max_size = match parsed.max_size {
        Some(value) => Some(crate::preview::thumbnail::validate_max_size(value)?),
        None => None,
    };
    let read = match kind {
        PreviewIdKind::Committed => read_committed(state, auth, &parsed.preview_id, max_size)?,
        PreviewIdKind::Draft => read_draft(state, auth, &parsed.preview_id, max_size)?,
    };
    let result = preview_read_result(read);
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

struct PreviewReadOutput {
    manifest: PreviewManifest,
    bytes: Vec<u8>,
    image_sha256: String,
}

type PreviewIndexRow = (String, Option<String>, Option<String>, Option<String>);

fn preview_read_result(read: PreviewReadOutput) -> PreviewReadResult {
    let byte_length = read.bytes.len() as u64;
    let data_base64 = base64::engine::general_purpose::STANDARD.encode(&read.bytes);
    PreviewReadResult {
        preview: read.manifest,
        mime: "image/png".to_string(),
        byte_length,
        image_sha256: read.image_sha256,
        data_base64,
    }
}

fn read_committed(
    state: &CoreState,
    auth: &AuthContext,
    preview_id: &str,
    max_size: Option<u32>,
) -> Result<PreviewReadOutput, ApiError> {
    let (manifest, version, index_sha256, index_generated_at) = {
        let conn = state.db.lock();
        let row: Option<PreviewIndexRow> = crate::storage::db::map_db(
            "preview index lookup",
            conn.query_row(
                "SELECT asset_id, manifest_json, content_sha256, generated_at
                 FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'preview'",
                params![preview_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional(),
        )?;
        let Some((_asset_id, Some(manifest_json), index_sha256, index_generated_at)) = row else {
            return Err(not_found());
        };
        let manifest: PreviewManifest = serde_json::from_str(&manifest_json).map_err(|error| {
            crate::storage::db::internal_error("preview manifest decode", error)
        })?;
        if manifest.preview_id != preview_id {
            return Err(not_found());
        }
        let Some(asset) = crate::assets::load_asset(&conn, &manifest.asset_id)? else {
            return Err(not_found());
        };
        if asset.lifecycle == shiori_api::LifecycleState::Purged {
            return Err(not_found());
        }
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(not_found());
        }
        let Some(version) = crate::assets::load_version(&conn, &manifest.version_id)? else {
            return Err(not_found());
        };
        if version.asset_id != asset.asset_id {
            return Err(not_found());
        }
        if !version
            .file_refs
            .iter()
            .any(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
        {
            return Err(not_found());
        }
        (manifest, version, index_sha256, index_generated_at)
    };
    if let Some(max_size) = max_size
        && crate::preview::thumbnail::needs_downscale(manifest.width, manifest.height, max_size)
    {
        // The full cache file gates the derived_paused conflict: only when it
        // exists can a cached thumbnail serve the read without touching it.
        let full_path_exists = preview_file_path(state.library.root(), preview_id).is_file();
        if full_path_exists
            && let Some(full_sha) = index_sha256.as_deref().filter(|value| !value.is_empty())
            && let Some(output) =
                read_cached_thumbnail(state, &manifest, preview_id, max_size, full_sha)?
        {
            return Ok(output);
        }
        let full = read_committed_full(
            state,
            &manifest,
            preview_id,
            &version,
            index_sha256,
            index_generated_at,
        )?;
        if let Some(output) =
            read_cached_thumbnail(state, &manifest, preview_id, max_size, &full.image_sha256)?
        {
            return Ok(output);
        }
        let Some(thumb_bytes) =
            crate::preview::thumbnail::downsample_png_bytes(&full.bytes, max_size)?
        else {
            return Ok(full);
        };
        crate::preview::thumbnail::write_thumbnail_cache(
            state.library.root(),
            preview_id,
            max_size,
            &thumb_bytes,
        )?;
        let thumb_sha = sha256_hex(&thumb_bytes);
        let now_text = now_rfc3339();
        {
            let conn = state.db.lock();
            upsert_thumbnail_index(
                &conn,
                &manifest,
                preview_id,
                max_size,
                &thumb_sha,
                &full.image_sha256,
                &now_text,
            )?;
        }
        return Ok(PreviewReadOutput {
            manifest,
            bytes: thumb_bytes,
            image_sha256: thumb_sha,
        });
    }
    read_committed_full(
        state,
        &manifest,
        preview_id,
        &version,
        index_sha256,
        index_generated_at,
    )
}

fn read_committed_full(
    state: &CoreState,
    manifest: &PreviewManifest,
    preview_id: &str,
    version: &VersionRow,
    index_sha256: Option<String>,
    index_generated_at: Option<String>,
) -> Result<PreviewReadOutput, ApiError> {
    let path = preview_file_path(state.library.root(), preview_id);
    match fs::read(&path) {
        Ok(bytes) => {
            let content_sha = sha256_hex(&bytes);
            // A cache hit still repairs a missing/stale derived index digest, but
            // avoids taking a write lock when the index already records it.
            let digest_recorded = index_sha256.as_deref() == Some(content_sha.as_str())
                && index_generated_at
                    .as_deref()
                    .is_some_and(|value| !value.is_empty());
            if !digest_recorded {
                let now_text = now_rfc3339();
                let conn = state.db.lock();
                crate::storage::db::map_db(
                    "preview cache index digest repair",
                    conn.execute(
                        "UPDATE derived_outputs
                         SET content_sha256 = ?1, generated_at = ?2
                         WHERE cache_key = ?3 AND output_kind = 'preview'",
                        params![content_sha.as_str(), now_text, preview_id],
                    ),
                )?;
            }
            return Ok(PreviewReadOutput {
                manifest: manifest.clone(),
                bytes,
                image_sha256: content_sha,
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(crate::storage::db::internal_error(
                "preview cache read",
                error,
            ));
        }
    }
    // Cache file missing: rebuild on demand unless derived processing is paused.
    {
        let conn = state.db.lock();
        if crate::jobs::derived::derived_paused_conn(&conn)? {
            return Err(derived_paused_error(preview_id));
        }
    }
    let bytes = if manifest.timed.is_some() {
        crate::timed::render_cached_timed_manifest(state, manifest, version)?
    } else if manifest.model.is_some() {
        crate::content::model::render::render_cached_model_manifest(state, manifest, version)?
    } else {
        let files = load_version_preview_files(state.library.root(), version)?;
        render_manifest_png(manifest, &files)?
    };
    write_preview_cache(state.library.root(), preview_id, &bytes)?;
    let now_text = now_rfc3339();
    let content_sha = sha256_hex(&bytes);
    {
        let conn = state.db.lock();
        crate::storage::db::map_db(
            "preview cache index update",
            conn.execute(
                "UPDATE derived_outputs
                 SET content_sha256 = ?1, generated_at = ?2
                 WHERE cache_key = ?3 AND output_kind = 'preview'",
                params![content_sha.as_str(), now_text, preview_id],
            ),
        )?;
    }
    Ok(PreviewReadOutput {
        manifest: manifest.clone(),
        bytes,
        image_sha256: content_sha,
    })
}

fn upsert_thumbnail_index(
    conn: &Connection,
    manifest: &PreviewManifest,
    preview_id: &str,
    max_size: u32,
    content_sha256: &str,
    source_preview_sha256: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let relative_path = crate::preview::thumbnail::thumbnail_relative_path(preview_id, max_size)?;
    let cache_key = crate::preview::thumbnail::thumbnail_cache_key(preview_id, max_size);
    // Bind each cached variant to the exact full preview bytes it was derived
    // from so a rebuilt/refreshed full cache invalidates stale thumbnails.
    let manifest_json = serde_json::json!({
        "source_preview_sha256": source_preview_sha256,
    })
    .to_string();
    crate::storage::db::map_db(
        "preview thumbnail index upsert",
        conn.execute(
            "INSERT INTO derived_outputs(
                cache_key, output_kind, asset_id, version_id, processor_id,
                processor_version, relative_path, content_sha256, generated_at,
                manifest_json
             ) VALUES (?1, 'preview_thumbnail', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(cache_key) DO UPDATE SET
                output_kind = 'preview_thumbnail',
                asset_id = excluded.asset_id,
                version_id = excluded.version_id,
                processor_id = excluded.processor_id,
                processor_version = excluded.processor_version,
                relative_path = excluded.relative_path,
                content_sha256 = excluded.content_sha256,
                generated_at = excluded.generated_at,
                manifest_json = excluded.manifest_json",
            params![
                cache_key,
                manifest.asset_id,
                manifest.version_id,
                manifest.processor.id,
                manifest.processor.version,
                relative_path,
                content_sha256,
                now_text,
                manifest_json,
            ],
        ),
    )?;
    Ok(())
}

fn read_cached_thumbnail(
    state: &CoreState,
    manifest: &PreviewManifest,
    preview_id: &str,
    max_size: u32,
    expected_full_sha256: &str,
) -> Result<Option<PreviewReadOutput>, ApiError> {
    let cache_key = crate::preview::thumbnail::thumbnail_cache_key(preview_id, max_size);
    let recorded: Option<(String, String, Option<String>)> = {
        let conn = state.db.lock();
        crate::storage::db::map_db(
            "preview thumbnail index lookup",
            conn.query_row(
                "SELECT content_sha256, generated_at, manifest_json FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'preview_thumbnail'",
                params![cache_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional(),
        )?
    };
    let Some((recorded_sha, generated_at, Some(manifest_json))) = recorded else {
        return Ok(None);
    };
    if recorded_sha.is_empty() || generated_at.is_empty() {
        return Ok(None);
    }
    let source_matches = serde_json::from_str::<serde_json::Value>(&manifest_json)
        .ok()
        .and_then(|value| {
            value
                .get("source_preview_sha256")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|source| source == expected_full_sha256);
    if !source_matches {
        return Ok(None);
    }
    let path =
        crate::preview::thumbnail::thumbnail_file_path(state.library.root(), preview_id, max_size)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(crate::storage::db::internal_error(
                "preview thumbnail cache read",
                error,
            ));
        }
    };
    let content_sha = sha256_hex(&bytes);
    if content_sha != recorded_sha {
        return Ok(None);
    }
    Ok(Some(PreviewReadOutput {
        manifest: manifest.clone(),
        bytes,
        image_sha256: content_sha,
    }))
}

struct DraftPreviewLookup {
    manifest: PreviewManifest,
    draft_id: String,
    item_index: u32,
    root_id: String,
    source_kind: String,
    upload_id: Option<String>,
    plan_json: String,
}

fn apply_draft_thumbnail(
    manifest: PreviewManifest,
    bytes: Vec<u8>,
    image_sha256: String,
    max_size: Option<u32>,
) -> Result<PreviewReadOutput, ApiError> {
    if let Some(max_size) = max_size
        && crate::preview::thumbnail::needs_downscale(manifest.width, manifest.height, max_size)
        && let Some(thumb_bytes) =
            crate::preview::thumbnail::downsample_png_bytes(&bytes, max_size)?
    {
        let thumb_sha = sha256_hex(&thumb_bytes);
        return Ok(PreviewReadOutput {
            manifest,
            bytes: thumb_bytes,
            image_sha256: thumb_sha,
        });
    }
    Ok(PreviewReadOutput {
        manifest,
        bytes,
        image_sha256,
    })
}

#[allow(clippy::type_complexity)]
fn read_draft(
    state: &CoreState,
    auth: &AuthContext,
    preview_id: &str,
    max_size: Option<u32>,
) -> Result<PreviewReadOutput, ApiError> {
    let lookup = {
        let conn = state.db.lock();
        let row: Option<(
            String,
            i64,
            String,
            String,
            String,
            Option<String>,
            i64,
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
        )> = crate::storage::db::map_db(
            "draft preview lookup",
            conn.query_row(
                "SELECT dp.draft_id, dp.item_index, dp.manifest_json, dp.relative_path,
                        d.owner_kind, d.owner_session_id, d.expires_epoch, d.status,
                        d.plan_json, d.root_id, d.draft_id, d.expires_at,
                        d.source_kind, d.upload_id
                 FROM draft_previews dp JOIN import_drafts d ON d.draft_id = dp.draft_id
                 WHERE dp.preview_id = ?1",
                params![preview_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                        row.get(11)?,
                        row.get(12)?,
                        row.get(13)?,
                    ))
                },
            )
            .optional(),
        )?;
        let Some((
            draft_id,
            item_index,
            manifest_json,
            _relative_path,
            owner_kind,
            owner_session_id,
            expires_epoch,
            status,
            plan_json,
            root_id,
            _,
            expires_at,
            source_kind,
            upload_id,
        )) = row
        else {
            return Err(not_found());
        };
        let visible = if auth.is_admin() {
            owner_kind == "admin"
        } else if let Some(session) = auth.session() {
            owner_kind == "session"
                && owner_session_id.as_deref() == Some(session.session_id.as_str())
        } else {
            false
        };
        if !visible {
            return Err(not_found());
        }
        if status != "open" {
            return Err(not_found());
        }
        let now_text = now_rfc3339();
        if expires_epoch <= now_epoch() || expires_at <= now_text {
            return Err(draft_expired_error());
        }
        let manifest: PreviewManifest = serde_json::from_str(&manifest_json).map_err(|error| {
            crate::storage::db::internal_error("draft preview manifest decode", error)
        })?;
        if manifest.preview_id != preview_id {
            return Err(not_found());
        }
        DraftPreviewLookup {
            manifest,
            draft_id,
            item_index: item_index.max(0) as u32,
            root_id,
            source_kind,
            upload_id,
            plan_json,
        }
    };
    let path = preview_file_path(state.library.root(), preview_id);
    match fs::read(&path) {
        Ok(bytes) => {
            let image_sha256 = sha256_hex(&bytes);
            return apply_draft_thumbnail(lookup.manifest, bytes, image_sha256, max_size);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(crate::storage::db::internal_error(
                "draft preview cache read",
                error,
            ));
        }
    }
    {
        let conn = state.db.lock();
        if crate::jobs::derived::derived_paused_conn(&conn)? {
            return Err(derived_paused_error(preview_id));
        }
    }
    let (root_path, planned) = {
        let conn = state.db.lock();
        let root_path = if lookup.source_kind == "upload" {
            String::new()
        } else {
            let root =
                crate::import::roots::find_root(&conn, &lookup.root_id)?.ok_or_else(not_found)?;
            root.path
        };
        let planned = crate::import::find_draft_item_in_plan(&lookup.plan_json, lookup.item_index)?;
        (root_path, planned)
    };
    let upload_base = if lookup.source_kind == "upload" {
        let upload_id = lookup.upload_id.as_deref().ok_or_else(not_found)?;
        Some(crate::import::upload::upload_dir_path(
            state.library.root(),
            upload_id,
        ))
    } else {
        None
    };
    let mut source_files: Vec<(FileRole, u32, String, String)> = Vec::new();
    source_files.push((
        FileRole::Primary,
        0,
        planned.source.clone(),
        planned.source_sha256.clone(),
    ));
    for extra in &planned.extra_files {
        source_files.push((
            extra.role,
            extra.ordinal,
            extra.source.clone(),
            extra.sha256.clone(),
        ));
    }
    let mut files = Vec::with_capacity(source_files.len());
    for (role, ordinal, source, expected_sha) in source_files {
        let canonical = match &upload_base {
            Some(base) => crate::import::upload::resolve_upload_source_path(base, &source)?,
            None => crate::import::resolve_import_source_for_import(
                state,
                Path::new(&root_path),
                &source,
            )?,
        };
        let decoded = crate::preview::media::read_and_decode_source(&canonical)?;
        if decoded.sha256 != expected_sha {
            return Err(not_found());
        }
        files.push(PreviewFilePixels {
            info: PreviewFileInfo {
                role,
                ordinal,
                blob_sha256: decoded.sha256.clone(),
                width: decoded.pixels.width,
                height: decoded.pixels.height,
            },
            pixels: decoded.pixels,
        });
    }
    let bytes = render_manifest_png(&lookup.manifest, &files)?;
    write_preview_cache(state.library.root(), preview_id, &bytes)?;
    let now_text = now_rfc3339();
    let content_sha = sha256_hex(&bytes);
    {
        let conn = state.db.lock();
        crate::storage::db::map_db(
            "draft preview cache update",
            conn.execute(
                "UPDATE draft_previews SET content_sha256 = ?1, generated_at = ?2
                 WHERE preview_id = ?3",
                params![content_sha.as_str(), now_text, preview_id],
            ),
        )?;
    }
    let _ = (lookup.draft_id, lookup.item_index);
    apply_draft_thumbnail(lookup.manifest, bytes, content_sha, max_size)
}

/// Helper used by previews.get callers/tests to check whether the default
/// preview cache for a version exists in the derived index.
pub fn preview_index_exists(conn: &Connection, preview_id: &str) -> Result<bool, ApiError> {
    let count: i64 = crate::storage::db::map_db(
        "preview index exists",
        conn.query_row(
            "SELECT COUNT(*) FROM derived_outputs WHERE cache_key = ?1 AND output_kind = 'preview'",
            params![preview_id],
            |row| row.get(0),
        ),
    )?;
    Ok(count > 0)
}

/// Convenience helper for tests/CLI: returns the status of batch result.
pub fn selection_status(success_count: u32, failure_count: u32) -> BatchStatus {
    if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    }
}
