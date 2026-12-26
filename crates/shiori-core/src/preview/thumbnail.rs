//! Deterministic preview thumbnails for `previews.read(max_size)`.
//!
//! Thumbnails are read-time derivatives of the full preview cache: the
//! manifest, `preview_id` and full cache PNG never change. Downsampling is a
//! pure area-average (box filter) with premultiplied-alpha colour averaging so
//! repeated reads of the same preview and size yield identical bytes and
//! `image_sha256`.

use std::path::{Path, PathBuf};

use shiori_api::{ApiError, ErrorCode, MAX_PREVIEW_MAX_SIZE, MIN_PREVIEW_MAX_SIZE};

use crate::preview::media::DecodedPixels;

/// Relative directory for committed thumbnail cache files.
const THUMBNAIL_DIR: &str = "derived/previews/thumbs";

/// Upper bound for encoded thumbnail pixels (2048 × 2048 RGBA8).
const MAX_THUMBNAIL_PIXELS: u64 = (MAX_PREVIEW_MAX_SIZE as u64) * (MAX_PREVIEW_MAX_SIZE as u64);

/// Validates an explicit `max_size` against the contract range.
pub fn validate_max_size(max_size: u32) -> Result<u32, ApiError> {
    if !(MIN_PREVIEW_MAX_SIZE..=MAX_PREVIEW_MAX_SIZE).contains(&max_size) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("max_size must be between {MIN_PREVIEW_MAX_SIZE} and {MAX_PREVIEW_MAX_SIZE}"),
        )
        .with_detail("field", "max_size")
        .with_detail("reason", "out_of_range")
        .with_detail("min", MIN_PREVIEW_MAX_SIZE)
        .with_detail("max", MAX_PREVIEW_MAX_SIZE));
    }
    Ok(max_size)
}

/// Whether a preview of `width` × `height` exceeds `max_size` on its longest side.
pub fn needs_downscale(width: u32, height: u32, max_size: u32) -> bool {
    width.max(height) > max_size
}

/// Computes deterministic thumbnail dimensions: longest side equals `max_size`
/// (when downscaling), the other side is `max(1, floor(dim * max_size / longest))`.
pub fn thumbnail_dimensions(width: u32, height: u32, max_size: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_size || longest == 0 {
        return (width, height);
    }
    let scaled =
        |dim: u32| -> u32 { ((dim as u64 * max_size as u64) / longest as u64).max(1) as u32 };
    if width >= height {
        (max_size, scaled(height))
    } else {
        (scaled(width), max_size)
    }
}

fn round_div(numerator: u64, denominator: u64) -> u64 {
    (numerator + denominator / 2)
        .checked_div(denominator)
        .unwrap_or(0)
}

/// Area-averages straight-alpha RGBA8 pixels into a smaller buffer.
///
/// Each output pixel covers a disjoint source rectangle; colour channels are
/// averaged premultiplied by alpha so transparent pixels do not darken edges.
pub fn downsample_rgba(
    width: u32,
    height: u32,
    rgba: &[u8],
    target_width: u32,
    target_height: u32,
) -> Result<Vec<u8>, ApiError> {
    if width == 0
        || height == 0
        || target_width == 0
        || target_height == 0
        || target_width > width
        || target_height > height
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "invalid thumbnail downsampling dimensions",
        ));
    }
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if rgba.len() < expected {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "thumbnail source pixel buffer is truncated",
        ));
    }
    let mut output = vec![0u8; (target_width as usize) * (target_height as usize) * 4];
    for ty in 0..target_height {
        let y0 = ((ty as u64 * height as u64) / target_height as u64) as u32;
        let y1 = ((((ty as u64 + 1) * height as u64) / target_height as u64).max(y0 as u64 + 1)
            as u32)
            .min(height);
        for tx in 0..target_width {
            let x0 = ((tx as u64 * width as u64) / target_width as u64) as u32;
            let x1 = ((((tx as u64 + 1) * width as u64) / target_width as u64).max(x0 as u64 + 1)
                as u32)
                .min(width);
            let count = ((x1 - x0) as u64) * ((y1 - y0) as u64);
            let mut sum_a: u64 = 0;
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let index = ((sy as usize) * (width as usize) + (sx as usize)) * 4;
                    let alpha = rgba[index + 3] as u64;
                    sum_a += alpha;
                    sum_r += rgba[index] as u64 * alpha;
                    sum_g += rgba[index + 1] as u64 * alpha;
                    sum_b += rgba[index + 2] as u64 * alpha;
                }
            }
            let out_alpha = round_div(sum_a, count) as u8;
            let (out_r, out_g, out_b) = if sum_a > 0 {
                (
                    round_div(sum_r, sum_a) as u8,
                    round_div(sum_g, sum_a) as u8,
                    round_div(sum_b, sum_a) as u8,
                )
            } else {
                (0, 0, 0)
            };
            let out_index = ((ty as usize) * (target_width as usize) + (tx as usize)) * 4;
            output[out_index..out_index + 4].copy_from_slice(&[out_r, out_g, out_b, out_alpha]);
        }
    }
    Ok(output)
}

/// Decodes a full preview PNG and, when its longest side exceeds `max_size`,
/// returns deterministic downsampled PNG bytes. Returns `None` when no
/// downscaling is needed (callers return the original full PNG unchanged).
pub fn downsample_png_bytes(bytes: &[u8], max_size: u32) -> Result<Option<Vec<u8>>, ApiError> {
    let decoded: DecodedPixels = crate::preview::media::decode_png_bytes_for_preview(bytes)?;
    if !needs_downscale(decoded.width, decoded.height, max_size) {
        return Ok(None);
    }
    let (target_width, target_height) =
        thumbnail_dimensions(decoded.width, decoded.height, max_size);
    let rgba = downsample_rgba(
        decoded.width,
        decoded.height,
        &decoded.rgba,
        target_width,
        target_height,
    )?;
    let png = crate::preview::processor::encode_rgba_png_bounded(
        target_width,
        target_height,
        &rgba,
        MAX_THUMBNAIL_PIXELS,
    )?;
    Ok(Some(png))
}

/// Cache key recorded in `derived_outputs` for a committed thumbnail variant.
pub fn thumbnail_cache_key(preview_id: &str, max_size: u32) -> String {
    format!("thumb_{preview_id}_{max_size}")
}

fn ensure_thumbnail_path_inputs(preview_id: &str, max_size: u32) -> Result<(), ApiError> {
    if crate::preview::validate_preview_id(preview_id).is_none() {
        return Err(ApiError::new(ErrorCode::Internal, "invalid preview id"));
    }
    validate_max_size(max_size)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "invalid thumbnail max_size"))?;
    Ok(())
}

/// Relative path under the library root for a committed thumbnail file.
pub fn thumbnail_relative_path(preview_id: &str, max_size: u32) -> Result<String, ApiError> {
    ensure_thumbnail_path_inputs(preview_id, max_size)?;
    Ok(format!("{THUMBNAIL_DIR}/{preview_id}_{max_size}.png"))
}

pub fn thumbnail_file_path(
    library_root: &Path,
    preview_id: &str,
    max_size: u32,
) -> Result<PathBuf, ApiError> {
    ensure_thumbnail_path_inputs(preview_id, max_size)?;
    Ok(library_root
        .join("derived")
        .join("previews")
        .join("thumbs")
        .join(format!("{preview_id}_{max_size}.png")))
}

/// Writes a thumbnail file atomically with private permissions.
pub fn write_thumbnail_cache(
    library_root: &Path,
    preview_id: &str,
    max_size: u32,
    bytes: &[u8],
) -> Result<(), ApiError> {
    let target = thumbnail_file_path(library_root, preview_id, max_size)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            crate::storage::db::internal_error("thumbnail directory create", error)
        })?;
    }
    crate::storage::fsutil::write_atomic_private(&target, bytes)
        .map_err(|error| crate::storage::db::internal_error("thumbnail cache write", error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_dimensions_preserve_aspect_and_never_upscale() {
        assert_eq!(thumbnail_dimensions(2072, 544, 256), (256, 67));
        assert_eq!(thumbnail_dimensions(544, 2072, 256), (67, 256));
        assert_eq!(thumbnail_dimensions(400, 200, 256), (256, 128));
        assert_eq!(thumbnail_dimensions(400, 200, 512), (400, 200));
        assert_eq!(thumbnail_dimensions(2048, 1, 16), (16, 1));
    }

    #[test]
    fn downsample_rgba_averages_premultiplied_blocks() {
        // 2x2: two opaque red pixels and two fully transparent pixels.
        let mut rgba = vec![0u8; 16];
        rgba[0..4].copy_from_slice(&[255, 0, 0, 255]);
        rgba[4..8].copy_from_slice(&[255, 0, 0, 255]);
        let output = downsample_rgba(2, 2, &rgba, 1, 1).expect("downsample");
        assert_eq!(output, vec![255, 0, 0, 128]);
    }

    #[test]
    fn downsample_png_bytes_is_deterministic_and_noop_within_limit() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [(index * 16) as u8, (255 - index * 16) as u8, 128, 255];
        }
        let full = crate::preview::processor::encode_rgba_png(4, 4, &rgba).expect("encode");
        assert_eq!(downsample_png_bytes(&full, 8).expect("no upscale"), None);
        let first = downsample_png_bytes(&full, 2)
            .expect("downsample once")
            .expect("downsampled");
        let second = downsample_png_bytes(&full, 2)
            .expect("downsample twice")
            .expect("downsampled");
        assert_eq!(first, second);
        let decoded = crate::preview::media::decode_png_bytes(&first).expect("decode thumb");
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.rgba.len(), 2 * 2 * 4);
    }
}
