//! Pluggable frame preview processor interface, registry and the built-in
//! `shiori-frame-preview` implementation (contract §9.3).
//!
//! Preview layout/rendering is deterministic and never touches authoritative
//! state. A processor advertises an identifier/version and layout parameters;
//! the preview cache key always includes both so switching implementations or
//! upgrading a version creates distinct cache entries and manifests.

use std::sync::{Arc, Mutex, OnceLock};

use shiori_api::{
    ApiError, ErrorCode, FileRole, PreviewBackground, PreviewKind, ProcessorRef, Rect, Size,
};

use crate::preview::media::{MAX_SOURCE_DIMENSION, MAX_SOURCE_PIXELS};

/// Multi-frame preview canvases (filmstrip/contact sheet for frame sequences
/// and timed previews) use a bounded budget that covers a 12-frame 1080p
/// sheet while keeping single-frame previews on the stricter source limits.
pub const PREVIEW_SINGLE_MAX_DIMENSION: u32 = MAX_SOURCE_DIMENSION + 64;
/// A source at the pixel cap still needs the fixed preview margin and label
/// overhead, so the single-frame layout budget includes 512 KiB above the source cap.
pub const PREVIEW_SINGLE_MAX_PIXELS: u64 = MAX_SOURCE_PIXELS + 512 * 1024;
pub const PREVIEW_MULTI_MAX_DIMENSION: u32 = 32_768;
pub const PREVIEW_MULTI_MAX_PIXELS: u64 = 64 * 1024 * 1024;

pub fn preview_output_limits(frame_count: usize) -> (u32, u64) {
    if frame_count > 1 {
        (PREVIEW_MULTI_MAX_DIMENSION, PREVIEW_MULTI_MAX_PIXELS)
    } else {
        (PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutParams {
    pub margin: u32,
    pub gap: u32,
    pub label_height: u32,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self {
            margin: 8,
            gap: 8,
            label_height: 16,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessorDescriptor {
    pub id: String,
    pub version: String,
    pub supported_kinds: Vec<PreviewKind>,
    /// Human-readable input/output specification for diagnostics.
    pub input_spec: String,
    pub output_spec: String,
    pub layout: LayoutParams,
}

impl ProcessorDescriptor {
    pub fn reference(&self) -> ProcessorRef {
        ProcessorRef {
            id: self.id.clone(),
            version: self.version.clone(),
        }
    }

    pub fn supports(&self, kind: PreviewKind) -> bool {
        self.supported_kinds.contains(&kind)
    }
}

#[derive(Debug, Clone)]
pub struct FrameLayoutInput {
    pub frame_key: String,
    pub empty: bool,
    pub source_rect: Rect,
    pub display_size: Size,
}

#[derive(Debug, Clone)]
pub struct LayoutRequest {
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub columns: u32,
    pub frames: Vec<FrameLayoutInput>,
}

#[derive(Debug, Clone)]
pub struct PreviewLayout {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Rect>,
}

#[derive(Debug, Clone)]
pub struct RenderFrame {
    pub label: u32,
    pub empty: bool,
    pub source_file: FileRole,
    pub source_file_ordinal: u32,
    pub source_rect: Rect,
    pub preview_rect: Rect,
    pub rotated: bool,
    pub trim: Option<Rect>,
}

pub struct RenderSource<'a> {
    pub role: FileRole,
    pub ordinal: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

pub struct RenderRequest<'a> {
    pub kind: PreviewKind,
    pub background: PreviewBackground,
    pub layout: &'a PreviewLayout,
    pub frames: Vec<RenderFrame>,
    pub sources: Vec<RenderSource<'a>>,
}

pub trait FramePreviewProcessor: Send + Sync {
    fn descriptor(&self) -> ProcessorDescriptor;

    /// Whether the implementation can currently run in this deployment.
    fn is_available(&self) -> bool {
        true
    }

    fn layout(&self, request: &LayoutRequest) -> Result<PreviewLayout, ApiError>;

    fn render_png(&self, request: &RenderRequest<'_>) -> Result<Vec<u8>, ApiError>;
}

fn invalid(message: impl Into<String>, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message).with_detail("reason", reason)
}

/// Shared layout calculation matching contract §9.3 exactly.
/// Alias matching the design's generic `Processor` terminology.
pub use FramePreviewProcessor as Processor;

pub fn compute_layout(
    params: LayoutParams,
    request: &LayoutRequest,
) -> Result<PreviewLayout, ApiError> {
    compute_layout_with_limits(
        params,
        request,
        PREVIEW_SINGLE_MAX_DIMENSION,
        PREVIEW_SINGLE_MAX_PIXELS,
    )
}

/// Layout calculation for committed previews, using the controlled multi-frame
/// budget when there is more than one frame.
pub fn compute_layout_for_preview(
    params: LayoutParams,
    request: &LayoutRequest,
) -> Result<PreviewLayout, ApiError> {
    let (max_dimension, max_pixels) = preview_output_limits(request.frames.len());
    compute_layout_with_limits(params, request, max_dimension, max_pixels)
}

pub fn compute_layout_with_limits(
    params: LayoutParams,
    request: &LayoutRequest,
    max_dimension: u32,
    max_pixels: u64,
) -> Result<PreviewLayout, ApiError> {
    if request.frames.is_empty() {
        return Err(invalid(
            "preview must contain at least one frame",
            "no_frames",
        ));
    }
    if request.columns == 0 {
        return Err(invalid("columns must be greater than zero", "out_of_range")
            .with_detail("field", "columns")
            .with_detail("min", 1));
    }
    let cell_width = request
        .frames
        .iter()
        .map(|frame| frame.display_size.width)
        .max()
        .unwrap_or(0);
    let cell_height = request
        .frames
        .iter()
        .map(|frame| frame.display_size.height)
        .max()
        .unwrap_or(0);
    if cell_width == 0 || cell_height == 0 {
        return Err(invalid(
            "preview frames must have non-zero dimensions",
            "invalid_frame_rect",
        ));
    }
    let n = request.frames.len() as u64;
    let columns = request.columns as u64;
    let rows = n.div_ceil(columns);
    let margin = params.margin as u64;
    let gap = params.gap as u64;
    let label_height = params.label_height as u64;
    let cell_w = cell_width as u64;
    let cell_h = cell_height as u64;
    let width = 2 * margin + columns * cell_w + (columns - 1) * gap;
    let height = 2 * margin + rows * (label_height + cell_h) + (rows - 1) * gap;
    if width > max_dimension as u64
        || height > max_dimension as u64
        || width.saturating_mul(height) > max_pixels
    {
        return Err(invalid(
            "preview dimensions exceed the maximum output size",
            "pixel_limit_exceeded",
        )
        .with_detail("max_dimension", max_dimension)
        .with_detail("max_pixels", max_pixels)
        .with_detail("width", width)
        .with_detail("height", height));
    }
    let mut frames = Vec::with_capacity(request.frames.len());
    for (index, frame) in request.frames.iter().enumerate() {
        let col = (index as u64) % columns;
        let row = (index as u64) / columns;
        let x = margin + col * (cell_w + gap);
        let y = margin + row * (label_height + cell_h + gap) + label_height;
        let display = frame.display_size;
        frames.push(Rect {
            x: x as u32,
            y: y as u32,
            width: display.width,
            height: display.height,
        });
    }
    Ok(PreviewLayout {
        width: width as u32,
        height: height as u32,
        frames,
    })
}

#[allow(clippy::too_many_arguments)]
fn fill_cell_background(
    image: &mut [u8],
    width: u32,
    height: u32,
    cell_x: u32,
    cell_y: u32,
    cell_width: u32,
    cell_height: u32,
    background: PreviewBackground,
) {
    let x_end = cell_x.saturating_add(cell_width).min(width);
    let y_end = cell_y.saturating_add(cell_height).min(height);
    if cell_x >= x_end || cell_y >= y_end {
        return;
    }
    let pixels_per_row = (x_end - cell_x) as usize;
    let row_bytes = pixels_per_row * 4;
    let stride = width as usize * 4;
    for y in cell_y..y_end {
        let start = y as usize * stride + cell_x as usize * 4;
        let row = &mut image[start..start + row_bytes];
        match background {
            PreviewBackground::Light => {
                for pixel in row.as_chunks_mut::<4>().0 {
                    *pixel = [0xF5, 0xF5, 0xF5, 255];
                }
            }
            PreviewBackground::Dark => {
                for pixel in row.as_chunks_mut::<4>().0 {
                    *pixel = [0x20, 0x20, 0x20, 255];
                }
            }
            PreviewBackground::Checkerboard => {
                let ly = (y - cell_y) / 8;
                for (block_index, block) in row.chunks_mut(32).enumerate() {
                    let pixel = if (block_index as u32 + ly).is_multiple_of(2) {
                        [0xCC, 0xCC, 0xCC, 255]
                    } else {
                        [0xFF, 0xFF, 0xFF, 255]
                    };
                    for chunk in block.as_chunks_mut::<4>().0 {
                        *chunk = pixel;
                    }
                }
            }
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn draw_label(
    image: &mut [u8],
    width: u32,
    height: u32,
    frame: &RenderFrame,
    cell_x: u32,
    cell_y: u32,
    cell_width: u32,
    label_height: u32,
    color: [u8; 4],
) {
    let text = frame.label.to_string();
    let mut cursor_x = cell_x.saturating_add(4);
    let base_y = cell_y.saturating_add(4);
    for ch in text.chars() {
        let Some(digit) = ch.to_digit(10) else {
            continue;
        };
        let glyph = DIGITS[digit as usize];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if bits & (1 << (4 - col)) != 0 {
                    let x = cursor_x + col;
                    let y = base_y + row as u32;
                    if x < cell_x + cell_width && y < cell_y + label_height {
                        put_pixel(image, width, height, x, y, color);
                    }
                }
            }
        }
        cursor_x = cursor_x.saturating_add(6);
    }
}

/// Composes one frame's straight-alpha RGBA8 pixel canvas of size
/// `display_width x display_height`: extracts `source_rect`, rotates it 90
/// degrees clockwise when requested, and places it at `trim` or `(0,0)`.
#[allow(clippy::too_many_arguments)]
pub fn compose_frame_pixels(
    source_rgba: &[u8],
    source_width: u32,
    source_height: u32,
    source_rect: Rect,
    rotated: bool,
    trim: Option<Rect>,
    display_width: u32,
    display_height: u32,
) -> Result<Vec<u8>, ApiError> {
    if source_rgba.len() < (source_width as usize) * (source_height as usize) * 4 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "source pixel buffer is truncated",
        ));
    }
    if source_rect.x as u64 + source_rect.width as u64 > source_width as u64
        || source_rect.y as u64 + source_rect.height as u64 > source_height as u64
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview frame rect is outside source bounds",
        ));
    }
    let content_width = if rotated {
        source_rect.height
    } else {
        source_rect.width
    };
    let content_height = if rotated {
        source_rect.width
    } else {
        source_rect.height
    };
    let offset_x = trim.map(|rect| rect.x).unwrap_or(0);
    let offset_y = trim.map(|rect| rect.y).unwrap_or(0);
    if offset_x as u64 + content_width as u64 > display_width as u64
        || offset_y as u64 + content_height as u64 > display_height as u64
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "frame content does not fit the display canvas",
        ));
    }
    let mut canvas = vec![0u8; (display_width as usize) * (display_height as usize) * 4];
    if !rotated
        && trim.is_none()
        && display_width == source_rect.width
        && display_height == source_rect.height
    {
        // Fast path: no rotation/trim and the canvas matches the source rect.
        let row_bytes = source_rect.width as usize * 4;
        if source_rect.x == 0
            && source_rect.y == 0
            && source_rect.width == source_width
            && source_rect.height == source_height
        {
            let canvas_len = canvas.len();
            canvas.copy_from_slice(&source_rgba[..canvas_len]);
        } else {
            let source_stride = source_width as usize * 4;
            let base_y = source_rect.y as usize;
            let base_x = source_rect.x as usize * 4;
            for row in 0..source_rect.height as usize {
                let src_start = (base_y + row) * source_stride + base_x;
                let dst_start = row * row_bytes;
                canvas[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&source_rgba[src_start..src_start + row_bytes]);
            }
        }
        return Ok(canvas);
    }
    for y in 0..source_rect.height {
        for x in 0..source_rect.width {
            let sx = source_rect.x + x;
            let sy = source_rect.y + y;
            let src_index = ((sy as usize) * (source_width as usize) + sx as usize) * 4;
            let pixel = &source_rgba[src_index..src_index + 4];
            let (dx, dy) = if rotated {
                (source_rect.height - 1 - y, x)
            } else {
                (x, y)
            };
            let canvas_x = offset_x + dx;
            let canvas_y = offset_y + dy;
            let dst_index =
                ((canvas_y as usize) * (display_width as usize) + canvas_x as usize) * 4;
            canvas[dst_index..dst_index + 4].copy_from_slice(pixel);
        }
    }
    Ok(canvas)
}

/// Encodes a straight-alpha RGBA8 image as a deterministic PNG without
/// ancillary chunks (IHDR/IDAT/IEND only; contract §8.39).
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ApiError> {
    encode_rgba_png_bounded(width, height, rgba, MAX_SOURCE_PIXELS)
}

pub fn encode_rgba_png_bounded(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_pixels: u64,
) -> Result<Vec<u8>, ApiError> {
    if width == 0
        || height == 0
        || (width as u64).saturating_mul(height as u64) > max_pixels
        || rgba.len() < (width as usize) * (height as usize) * 4
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "invalid frame canvas for PNG encoding",
        ));
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("frame PNG encode failed: {error}"),
            )
        })?;
        writer.write_image_data(rgba).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("frame PNG encode failed: {error}"),
            )
        })?;
    }
    Ok(output)
}

fn layout_columns(
    kind: PreviewKind,
    frames: &[RenderFrame],
    layout: &PreviewLayout,
    params: LayoutParams,
) -> u32 {
    let cell_width = frames
        .iter()
        .map(|frame| frame.preview_rect.width)
        .max()
        .unwrap_or(0);
    if kind == PreviewKind::Filmstrip {
        frames.len().max(1) as u32
    } else if kind == PreviewKind::Frame {
        1
    } else {
        let stride = cell_width + params.gap;
        let mut cols = 1u32;
        let total = layout.width;
        if stride > 0 && total > 2 * params.margin + cell_width {
            cols = (total - 2 * params.margin + params.gap) / stride.max(1);
        }
        cols.max(1)
    }
}

/// Incremental layout canvas used by both the batch renderer and timed
/// previews so frames can be composed and released one at a time.
pub struct LayoutRenderCanvas {
    background: PreviewBackground,
    layout: PreviewLayout,
    frames: Vec<RenderFrame>,
    image: Vec<u8>,
    columns: u32,
    max_pixels: u64,
}

impl LayoutRenderCanvas {
    pub fn new(
        params: LayoutParams,
        kind: PreviewKind,
        background: PreviewBackground,
        layout: PreviewLayout,
        frames: Vec<RenderFrame>,
    ) -> Result<Self, ApiError> {
        let width = layout.width;
        let height = layout.height;
        if layout.frames.len() != frames.len() {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "preview layout does not match frame list",
            ));
        }
        let (max_dimension, max_pixels) = preview_output_limits(frames.len());
        if width > max_dimension
            || height > max_dimension
            || width == 0
            || height == 0
            || (width as u64).saturating_mul(height as u64) > max_pixels
        {
            return Err(invalid(
                "preview dimensions exceed the maximum output size",
                "pixel_limit_exceeded",
            )
            .with_detail("max_dimension", max_dimension)
            .with_detail("max_pixels", max_pixels)
            .with_detail("width", width)
            .with_detail("height", height));
        }
        let cell_width = frames
            .iter()
            .map(|frame| frame.preview_rect.width)
            .max()
            .unwrap_or(0);
        let cell_height = frames
            .iter()
            .map(|frame| frame.preview_rect.height)
            .max()
            .unwrap_or(0);
        let columns = layout_columns(kind, &frames, &layout, params);
        let mut image = vec![0u8; (width as usize) * (height as usize) * 4];
        let label_color = match background {
            PreviewBackground::Dark => [0xFF, 0xFF, 0xFF, 255],
            _ => [0x00, 0x00, 0x00, 255],
        };
        for (index, frame) in frames.iter().enumerate() {
            let col = (index as u32) % columns;
            let row = (index as u32) / columns;
            let cell_x = params.margin + col * (cell_width + params.gap);
            let cell_y = params.margin + row * (params.label_height + cell_height + params.gap);
            let full_height = params.label_height + cell_height;
            fill_cell_background(
                &mut image,
                width,
                height,
                cell_x,
                cell_y,
                cell_width,
                full_height,
                background,
            );
            draw_label(
                &mut image,
                width,
                height,
                frame,
                cell_x,
                cell_y,
                cell_width,
                params.label_height,
                label_color,
            );
        }
        Ok(Self {
            background,
            layout,
            frames,
            image,
            columns,
            max_pixels,
        })
    }

    pub fn background(&self) -> PreviewBackground {
        self.background
    }

    pub fn columns(&self) -> u32 {
        self.columns
    }

    pub fn draw_frame(&mut self, index: usize, source: &RenderSource<'_>) -> Result<(), ApiError> {
        let Some(frame) = self.frames.get(index).cloned() else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "preview frame index is out of range",
            ));
        };
        if frame.empty {
            return Ok(());
        }
        let width = self.layout.width;
        let height = self.layout.height;
        let dst = frame.preview_rect;
        let canvas = compose_frame_pixels(
            source.rgba,
            source.width,
            source.height,
            frame.source_rect,
            frame.rotated,
            frame.trim,
            dst.width,
            dst.height,
        )?;
        let x_end = dst.x.saturating_add(dst.width).min(width);
        let y_end = dst.y.saturating_add(dst.height).min(height);
        if dst.x >= x_end || dst.y >= y_end {
            return Ok(());
        }
        let copy_pixels = (x_end - dst.x) as usize;
        let copy_bytes = copy_pixels * 4;
        for y in dst.y..y_end {
            let canvas_row = (y - dst.y) as usize * dst.width as usize * 4;
            let src_row = &canvas[canvas_row..canvas_row + copy_bytes];
            let dst_row_start = y as usize * width as usize * 4 + dst.x as usize * 4;
            let dst_row = &mut self.image[dst_row_start..dst_row_start + copy_bytes];
            if src_row
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
            {
                dst_row.copy_from_slice(src_row);
                continue;
            }
            for (dst_pixel, src_pixel) in dst_row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                let a = src_pixel[3] as u32;
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    *dst_pixel = *src_pixel;
                    continue;
                }
                let inv = 255 - a;
                for channel in 0..3 {
                    let src_c = src_pixel[channel] as u32;
                    let dst_c = dst_pixel[channel] as u32;
                    dst_pixel[channel] = ((src_c * a + dst_c * inv + 127) / 255).min(255) as u8;
                }
                dst_pixel[3] = 255;
            }
        }
        Ok(())
    }

    pub fn encode_png(self) -> Result<Vec<u8>, ApiError> {
        encode_rgba_png_bounded(
            self.layout.width,
            self.layout.height,
            &self.image,
            self.max_pixels,
        )
    }
}

fn render_layout_png(
    params: LayoutParams,
    request: &RenderRequest<'_>,
) -> Result<Vec<u8>, ApiError> {
    let width = request.layout.width;
    let height = request.layout.height;
    if request.layout.frames.len() != request.frames.len() {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview layout does not match frame list",
        ));
    }
    let (max_dimension, max_pixels) = preview_output_limits(request.frames.len());
    if width == 0
        || height == 0
        || width > max_dimension
        || height > max_dimension
        || (width as u64).saturating_mul(height as u64) > max_pixels
    {
        return Err(invalid(
            "preview dimensions exceed the maximum output size",
            "pixel_limit_exceeded",
        )
        .with_detail("max_dimension", max_dimension)
        .with_detail("max_pixels", max_pixels));
    }
    for source in &request.sources {
        if source.rgba.len() < (source.width as usize) * (source.height as usize) * 4 {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "source pixel buffer is truncated",
            ));
        }
    }
    let mut canvas = LayoutRenderCanvas::new(
        params,
        request.kind,
        request.background,
        request.layout.clone(),
        request.frames.clone(),
    )?;
    for (index, frame) in request.frames.iter().enumerate() {
        if frame.empty {
            continue;
        }
        let Some(source) = request.sources.iter().find(|source| {
            source.role == frame.source_file && source.ordinal == frame.source_file_ordinal
        }) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "preview frame references a missing source file",
            ));
        };
        canvas.draw_frame(index, source)?;
    }
    canvas.encode_png()
}

#[derive(Debug, Default)]
pub struct ShioriFramePreview;

impl FramePreviewProcessor for ShioriFramePreview {
    fn descriptor(&self) -> ProcessorDescriptor {
        ProcessorDescriptor {
            id: "shiori-frame-preview".to_string(),
            version: "1".to_string(),
            supported_kinds: vec![
                PreviewKind::Frame,
                PreviewKind::ContactSheet,
                PreviewKind::Filmstrip,
                PreviewKind::SlotOverlay,
            ],
            input_spec: "png-rgba8-source-rects".to_string(),
            output_spec: "png-rgba8-preview-manifest-v1".to_string(),
            layout: LayoutParams::default(),
        }
    }

    fn layout(&self, request: &LayoutRequest) -> Result<PreviewLayout, ApiError> {
        compute_layout_for_preview(self.descriptor().layout, request)
    }

    fn render_png(&self, request: &RenderRequest<'_>) -> Result<Vec<u8>, ApiError> {
        render_layout_png(self.descriptor().layout, request)
    }
}

/// Second lossless crop implementation used only by tests (registered via a
/// fault-gated test environment variable). It intentionally shares the
/// contract layout math but carries a distinct processor identity.
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct LosslessCropPreviewProcessor;

#[cfg(debug_assertions)]
impl FramePreviewProcessor for LosslessCropPreviewProcessor {
    fn descriptor(&self) -> ProcessorDescriptor {
        ProcessorDescriptor {
            id: "lossless-crop-preview".to_string(),
            version: "1".to_string(),
            supported_kinds: vec![
                PreviewKind::Frame,
                PreviewKind::ContactSheet,
                PreviewKind::Filmstrip,
                PreviewKind::SlotOverlay,
            ],
            input_spec: "png-rgba8-source-rects".to_string(),
            output_spec: "png-rgba8-preview-manifest-v1".to_string(),
            layout: LayoutParams::default(),
        }
    }

    fn layout(&self, request: &LayoutRequest) -> Result<PreviewLayout, ApiError> {
        compute_layout_for_preview(self.descriptor().layout, request)
    }

    fn render_png(&self, request: &RenderRequest<'_>) -> Result<Vec<u8>, ApiError> {
        render_layout_png(self.descriptor().layout, request)
    }
}

#[derive(Default)]
struct Registry {
    initialized: bool,
    processors: Vec<Arc<dyn FramePreviewProcessor>>,
    selected_override: Option<String>,
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

fn registry_lock() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY
        .get_or_init(|| Mutex::new(Registry::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name).ok().as_deref() == Some("1")
}

/// Test-only overrides (debug builds with `SHIORI_ALLOW_TEST_FAULTS=1`):
/// - `SHIORI_TEST_PREVIEW_PROCESSORS=lossless-crop` (or the singular
///   `SHIORI_TEST_PREVIEW_PROCESSOR`) registers the lossless-crop test
///   implementation and selects it unless `SHIORI_PREVIEW_PROCESSOR` is set;
/// - `SHIORI_TEST_DISABLE_DEFAULT_PROCESSOR=1` skips registering the built-in
///   implementation to exercise the unavailable-processor path.
///
/// Release builds ignore all test overrides. Deployment selection uses
/// `SHIORI_PREVIEW_PROCESSOR=<id>[@<version>]`.
fn initialize(registry: &mut Registry) {
    if registry.initialized {
        return;
    }
    registry.initialized = true;
    registry.processors.clear();
    let allow_test = cfg!(debug_assertions) && env_truthy("SHIORI_ALLOW_TEST_FAULTS");
    let disable_default = allow_test
        && (env_truthy("SHIORI_TEST_DISABLE_DEFAULT_PROCESSOR")
            || env_truthy("SHIORI_TEST_PREVIEW_DISABLE_DEFAULT"));
    if !disable_default {
        registry.processors.push(Arc::new(ShioriFramePreview));
    }
    #[cfg(debug_assertions)]
    if allow_test {
        let extras = [
            std::env::var("SHIORI_TEST_PREVIEW_PROCESSORS").unwrap_or_default(),
            std::env::var("SHIORI_TEST_PREVIEW_PROCESSOR").unwrap_or_default(),
            std::env::var("SHIORI_TEST_PROCESSOR").unwrap_or_default(),
        ]
        .join(",");
        if extras
            .split(',')
            .map(str::trim)
            .any(|name| matches!(name, "lossless-crop" | "lossless_crop" | "lossless"))
        {
            registry
                .processors
                .push(Arc::new(LosslessCropPreviewProcessor));
            if registry.selected_override.is_none()
                && std::env::var("SHIORI_PREVIEW_PROCESSOR").is_err()
            {
                registry.selected_override = Some("lossless-crop-preview@1".to_string());
            }
        }
    }
    if registry.selected_override.is_none()
        && let Ok(selection) = std::env::var("SHIORI_PREVIEW_PROCESSOR")
        && !selection.trim().is_empty()
    {
        registry.selected_override = Some(selection.trim().to_string());
    }
}

fn matches_selection(descriptor: &ProcessorDescriptor, selection: &str) -> bool {
    if let Some((id, version)) = selection.split_once('@') {
        descriptor.id == id && descriptor.version == version
    } else {
        descriptor.id == selection
    }
}

pub fn register_processor(processor: Arc<dyn FramePreviewProcessor>) {
    let mut registry = registry_lock();
    initialize(&mut registry);
    let id = processor.descriptor().id;
    let version = processor.descriptor().version;
    registry.processors.retain(|existing| {
        let descriptor = existing.descriptor();
        !(descriptor.id == id && descriptor.version == version)
    });
    registry.processors.push(processor);
}

/// Selects the processor for a preview kind according to deployment
/// configuration, pinning its identity into the preview manifest/cache key.
pub fn selected_processor(kind: PreviewKind) -> Result<Arc<dyn FramePreviewProcessor>, ApiError> {
    let mut registry = registry_lock();
    initialize(&mut registry);
    let selection = registry.selected_override.clone();
    if let Some(selection) = selection {
        let found = registry.processors.iter().find(|processor| {
            let descriptor = processor.descriptor();
            matches_selection(&descriptor, &selection)
                && descriptor.supports(kind)
                && processor.is_available()
        });
        return found.cloned().ok_or_else(|| {
            ApiError::new(
                ErrorCode::UnsupportedType,
                "preview processor is unavailable",
            )
            .with_detail("reason", "processor_unavailable")
            .with_detail("kind", kind_as_str(kind))
            .with_detail("processor", selection)
        });
    }
    registry
        .processors
        .iter()
        .find(|processor| processor.descriptor().supports(kind) && processor.is_available())
        .cloned()
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::UnsupportedType,
                "preview processor is unavailable",
            )
            .with_detail("reason", "processor_unavailable")
            .with_detail("kind", kind_as_str(kind))
        })
}

/// Finds an exact processor identity for rebuilding a cached preview manifest.
pub fn find_processor(id: &str, version: &str) -> Option<Arc<dyn FramePreviewProcessor>> {
    let mut registry = registry_lock();
    initialize(&mut registry);
    registry
        .processors
        .iter()
        .find(|processor| {
            let descriptor = processor.descriptor();
            descriptor.id == id && descriptor.version == version && processor.is_available()
        })
        .cloned()
}

pub fn processor_unavailable_error(id: &str, version: &str) -> ApiError {
    ApiError::new(
        ErrorCode::UnsupportedType,
        "preview processor is unavailable",
    )
    .with_detail("reason", "processor_unavailable")
    .with_detail("processor_id", id)
    .with_detail("processor_version", version)
}

pub fn kind_as_str(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Frame => "frame",
        PreviewKind::ContactSheet => "contact_sheet",
        PreviewKind::Filmstrip => "filmstrip",
        PreviewKind::SlotOverlay => "slot_overlay",
    }
}

/// Test-only helper: reset the registry and optional selection override.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn reset_registry_for_tests(selection: Option<&str>) {
    let mut registry = registry_lock();
    registry.initialized = false;
    registry.processors.clear();
    registry.selected_override = selection.map(str::to_string);
    initialize(&mut registry);
}

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_selected_processor_for_tests(selection: Option<&str>) {
    let mut registry = registry_lock();
    initialize(&mut registry);
    registry.selected_override = selection.map(str::to_string);
}
