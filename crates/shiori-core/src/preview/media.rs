//! PNG validation and technical fact extraction.
//!
//! Decoding runs outside database transactions and locks. Images are always
//! expanded to straight-alpha RGBA8 for counting transparent pixels; source
//! pixels are never resampled.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use png::{ColorType, Transformations};
use shiori_api::{ApiError, ErrorCode, TechnicalFacts};

use crate::process::auth::sha256_hex;

/// Source still-image file size limit from contract §2.1.
pub const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
/// Non-raster import/package source limit (timed media packages, large model
/// archives) while still-image decoding keeps the tighter `MAX_SOURCE_BYTES`.
pub const MAX_IMPORT_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
/// Single image dimension limit from contract §2.1.
pub const MAX_SOURCE_DIMENSION: u32 = 8192;
/// Total decoded pixel limit from contract §2.1 (8192 × 8192 RGBA8).
pub const MAX_SOURCE_PIXELS: u64 = 64 * 1024 * 1024;
/// Multi-frame preview canvases may exceed source limits (matching
/// `preview::processor` output budgets); cached preview PNGs are decoded with
/// these bounds when building thumbnails.
const MAX_PREVIEW_DECODE_DIMENSION: u32 = 32_768;
// Covers both multi-frame (64M px) and single-frame (+512 KiB overhead) budgets.
const MAX_PREVIEW_DECODE_PIXELS: u64 = 64 * 1024 * 1024 + 512 * 1024;
const MAX_PREVIEW_DECODE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub has_alpha_channel: bool,
    pub total_pixel_count: u64,
    pub transparent_pixel_count: u64,
}

impl DecodedImage {
    pub fn technical_facts(&self, sha256: String, size_bytes: u64) -> TechnicalFacts {
        TechnicalFacts {
            mime: self.mime.clone(),
            size_bytes,
            sha256,
            source_width: self.width,
            source_height: self.height,
            has_alpha_channel: self.has_alpha_channel,
            total_pixel_count: self.total_pixel_count,
            transparent_pixel_count: self.transparent_pixel_count,
            is_fully_opaque: self.transparent_pixel_count == 0,
        }
    }
}

/// Full straight-alpha RGBA8 decode used by preview rendering and pixel
/// digests. `rgba` is row-major, 4 bytes per pixel.
#[derive(Debug, Clone)]
pub struct DecodedPixels {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub has_alpha_channel: bool,
    pub total_pixel_count: u64,
    pub transparent_pixel_count: u64,
    pub rgba: Vec<u8>,
}

impl DecodedPixels {
    pub fn image(&self) -> DecodedImage {
        DecodedImage {
            mime: self.mime.clone(),
            width: self.width,
            height: self.height,
            has_alpha_channel: self.has_alpha_channel,
            total_pixel_count: self.total_pixel_count,
            transparent_pixel_count: self.transparent_pixel_count,
        }
    }
}

/// A source file read into memory, hashed and decoded as a still image.
#[derive(Debug, Clone)]
pub struct DecodedSource {
    pub sha256: String,
    pub size_bytes: u64,
    pub pixels: Arc<DecodedPixels>,
}

impl DecodedSource {
    pub fn technical_facts(&self) -> TechnicalFacts {
        self.pixels
            .image()
            .technical_facts(self.sha256.clone(), self.size_bytes)
    }
}

const DECODE_CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;

struct CachedDecode {
    sha256: String,
    pixels: Arc<DecodedPixels>,
    bytes: usize,
}

fn decode_cache() -> &'static Mutex<VecDeque<CachedDecode>> {
    static CACHE: OnceLock<Mutex<VecDeque<CachedDecode>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Decodes a PNG by content hash with a bounded LRU so repeated import plans
/// during manual frame tuning reuse the RGBA buffer instead of re-inflating.
pub fn decode_png_bytes_cached(sha256: &str, bytes: &[u8]) -> Result<Arc<DecodedPixels>, ApiError> {
    if !sha256.is_empty() {
        let mut cache = decode_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(position) = cache.iter().position(|entry| entry.sha256 == sha256) {
            let entry = cache.remove(position).expect("cache position exists");
            let pixels = entry.pixels.clone();
            cache.push_back(entry);
            return Ok(pixels);
        }
    }
    let decoded = Arc::new(decode_png_bytes(bytes)?);
    let entry_bytes = decoded.rgba.len();
    if !sha256.is_empty() && entry_bytes > 0 && entry_bytes <= DECODE_CACHE_MAX_BYTES {
        let mut cache = decode_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut total: usize = cache.iter().map(|entry| entry.bytes).sum();
        while total + entry_bytes > DECODE_CACHE_MAX_BYTES {
            let Some(evicted) = cache.pop_front() else {
                break;
            };
            total = total.saturating_sub(evicted.bytes);
        }
        cache.push_back(CachedDecode {
            sha256: sha256.to_string(),
            pixels: decoded.clone(),
            bytes: entry_bytes,
        });
    }
    Ok(decoded)
}

/// Decodes a still image by content hash with a bounded LRU. PNG, JPEG and
/// PSD share the RGBA8 pipeline so previews and frame maps stay identical.
pub fn decode_still_image_bytes_cached(
    sha256: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<Arc<DecodedPixels>, ApiError> {
    if !sha256.is_empty() {
        let mut cache = decode_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(position) = cache.iter().position(|entry| entry.sha256 == sha256) {
            let entry = cache.remove(position).expect("cache position exists");
            let pixels = entry.pixels.clone();
            cache.push_back(entry);
            return Ok(pixels);
        }
    }
    let decoded = Arc::new(decode_still_image_bytes(mime, bytes)?);
    let entry_bytes = decoded.rgba.len();
    if !sha256.is_empty() && entry_bytes > 0 && entry_bytes <= DECODE_CACHE_MAX_BYTES {
        let mut cache = decode_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut total: usize = cache.iter().map(|entry| entry.bytes).sum();
        while total + entry_bytes > DECODE_CACHE_MAX_BYTES {
            let Some(evicted) = cache.pop_front() else {
                break;
            };
            total = total.saturating_sub(evicted.bytes);
        }
        cache.push_back(CachedDecode {
            sha256: sha256.to_string(),
            pixels: decoded.clone(),
            bytes: entry_bytes,
        });
    }
    Ok(decoded)
}

/// Decodes a still image (PNG, JPEG or PSD) to straight-alpha RGBA8.
pub fn decode_still_image_bytes(mime: &str, bytes: &[u8]) -> Result<DecodedPixels, ApiError> {
    match mime {
        "image/png" => decode_png_bytes(bytes),
        "image/jpeg" => decode_jpeg_bytes(bytes),
        "image/vnd.adobe.photoshop" => decode_psd_bytes(bytes),
        _ => Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "only PNG, JPEG and PSD images are supported",
        )
        .with_detail("reason", "unsupported_mime")
        .with_detail("mime", mime)),
    }
}

/// Detects the still-image format from magic bytes.
pub fn still_image_mime_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"8BPS") {
        Some("image/vnd.adobe.photoshop")
    } else {
        None
    }
}

/// Decodes a still-image blob from disk without trusting its extension.
pub fn decode_blob_image(path: &Path) -> Result<DecodedPixels, ApiError> {
    let size_bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    if size_bytes > MAX_SOURCE_BYTES {
        return Err(still_image_too_large_error());
    }
    let bytes =
        std::fs::read(path).map_err(|_| ApiError::new(ErrorCode::Internal, "blob missing"))?;
    let Some(mime) = still_image_mime_from_magic(&bytes) else {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "blob is not a supported still image",
        )
        .with_detail("reason", "unsupported_mime"));
    };
    decode_still_image_bytes(mime, &bytes)
}

/// Reads a source file once (bounded by the still-image limit), hashes its
/// bytes and decodes it to RGBA8. Runs outside database locks.
pub fn read_and_decode_source(path: &Path) -> Result<DecodedSource, ApiError> {
    let mut file =
        File::open(path).map_err(|_| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
        if read == 0 {
            break;
        }
        if bytes.len() as u64 + read as u64 > MAX_IMPORT_SOURCE_BYTES {
            return Err(import_too_large_error());
        }
        hasher.update(&buffer[..read]);
        bytes.extend_from_slice(&buffer[..read]);
    }
    let size_bytes = bytes.len() as u64;
    let sha256 = hex::encode(hasher.finalize());
    let mime = crate::content::mime_for_path_and_bytes(&path.to_string_lossy(), &bytes);
    let pixels =
        if mime == "image/png" || mime == "image/jpeg" || mime == "image/vnd.adobe.photoshop" {
            decode_still_image_bytes_cached(&sha256, &mime, &bytes)?
        } else {
            let Some(detected) = still_image_mime_from_magic(&bytes) else {
                return Err(ApiError::new(
                    ErrorCode::UnsupportedType,
                    "only PNG, JPEG and PSD images are supported",
                )
                .with_detail("reason", "unsupported_mime")
                .with_detail("mime", mime));
            };
            decode_still_image_bytes_cached(&sha256, detected, &bytes)?
        };
    Ok(DecodedSource {
        sha256,
        size_bytes,
        pixels,
    })
}

fn still_image_too_large_error() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        "source file exceeds 64 MiB limit",
    )
    .with_detail("reason", "file_too_large")
    .with_detail("field", "source")
    .with_detail("max_bytes", MAX_SOURCE_BYTES)
}

fn file_too_large_error() -> ApiError {
    still_image_too_large_error()
}

fn import_too_large_error() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        format!(
            "source file exceeds {} MiB limit",
            MAX_IMPORT_SOURCE_BYTES / (1024 * 1024)
        ),
    )
    .with_detail("reason", "file_too_large")
    .with_detail("field", "source")
    .with_detail("max_bytes", MAX_IMPORT_SOURCE_BYTES)
}

/// Decodes an already-validated PNG blob from disk to RGBA8 pixels. The blob
/// hash/format were verified when the blob was staged, so failures are
/// internal errors rather than per-item request errors.
pub fn decode_blob_png(path: &Path) -> Result<DecodedPixels, ApiError> {
    let file = File::open(path).map_err(|_| ApiError::new(ErrorCode::Internal, "blob missing"))?;
    let mut reader = BufReader::new(file);
    let size_bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    decode_png_reader(&mut reader, size_bytes)
}

pub fn decode_png_bytes(bytes: &[u8]) -> Result<DecodedPixels, ApiError> {
    let mut reader = Cursor::new(bytes);
    decode_png_reader(&mut reader, bytes.len() as u64)
}

/// Decodes an internally generated preview PNG (which may be a multi-frame
/// canvas larger than source image limits) for thumbnail downsampling.
pub fn decode_png_bytes_for_preview(bytes: &[u8]) -> Result<DecodedPixels, ApiError> {
    if bytes.len() as u64 > MAX_PREVIEW_DECODE_BYTES {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "preview PNG exceeds thumbnail decode byte limit",
        ));
    }
    let mut reader = Cursor::new(bytes);
    decode_png_reader_bounded(
        &mut reader,
        bytes.len() as u64,
        DecodeLimits {
            max_bytes: MAX_PREVIEW_DECODE_BYTES,
            max_dimension: MAX_PREVIEW_DECODE_DIMENSION,
            max_pixels: MAX_PREVIEW_DECODE_PIXELS,
        },
    )
}

struct DecodeLimits {
    max_bytes: u64,
    max_dimension: u32,
    max_pixels: u64,
}

fn decode_png_reader<R: Read + Seek>(
    reader: &mut R,
    size_bytes: u64,
) -> Result<DecodedPixels, ApiError> {
    decode_png_reader_bounded(
        reader,
        size_bytes,
        DecodeLimits {
            max_bytes: MAX_SOURCE_BYTES,
            max_dimension: MAX_SOURCE_DIMENSION,
            max_pixels: MAX_SOURCE_PIXELS,
        },
    )
}

fn decode_png_reader_bounded<R: Read + Seek>(
    reader: &mut R,
    size_bytes: u64,
    limits: DecodeLimits,
) -> Result<DecodedPixels, ApiError> {
    if size_bytes > limits.max_bytes {
        return Err(file_too_large_error());
    }
    let mut signature = [0u8; 8];
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
    let header_read = read_exact_or_short(reader, &mut signature)?;
    if header_read < signature.len()
        || signature != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    {
        return Err(
            ApiError::new(ErrorCode::UnsupportedType, "only PNG images are supported")
                .with_detail("reason", "unsupported_mime")
                .with_detail("mime", "unknown"),
        );
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
    let mut decoder = png::Decoder::new(reader);
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut png_reader = decoder.read_info().map_err(|error| {
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PNG image")
            .with_detail("reason", "invalid_png")
            .with_detail("field", "source")
            .with_detail("detail", error.to_string())
    })?;
    let (width, height, color_type, has_trns) = {
        let info = png_reader.info();
        (
            info.width,
            info.height,
            info.color_type,
            info.trns.is_some(),
        )
    };
    if width == 0 || height == 0 {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source image has zero dimension")
                .with_detail("reason", "invalid_png")
                .with_detail("field", "source"),
        );
    }
    if width > limits.max_dimension || height > limits.max_dimension {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "source image exceeds maximum dimension of {} pixels",
                limits.max_dimension
            ),
        )
        .with_detail("reason", "dimension_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_dimension", limits.max_dimension)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    let total_pixels = width as u64 * height as u64;
    if total_pixels > limits.max_pixels {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "source image exceeds maximum pixel count of {}",
                limits.max_pixels
            ),
        )
        .with_detail("reason", "pixel_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_pixels", limits.max_pixels)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    let has_alpha_channel =
        has_trns || matches!(color_type, ColorType::GrayscaleAlpha | ColorType::Rgba);
    let output_size = png_reader.output_buffer_size();
    let mut buffer = vec![0u8; output_size];
    let frame = png_reader.next_frame(&mut buffer).map_err(|error| {
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PNG image")
            .with_detail("reason", "invalid_png")
            .with_detail("field", "source")
            .with_detail("detail", error.to_string())
    })?;
    if frame.width != width || frame.height != height {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "decoded PNG dimensions do not match header",
        )
        .with_detail("reason", "invalid_png")
        .with_detail("field", "source"));
    }
    let raw_len = frame.buffer_size();
    let rgba = if frame.color_type == ColorType::Rgba {
        // RGBA sources are already in the target layout; avoid a second full-size copy.
        let expected = (width as usize) * (height as usize) * 4;
        if raw_len < expected {
            return invalid_decoded();
        }
        buffer.truncate(expected);
        buffer
    } else {
        to_rgba8(&buffer[..raw_len], frame.color_type, width, height)?
    };
    let mut transparent_pixel_count = 0u64;
    for pixel in rgba.as_chunks::<4>().0 {
        if pixel[3] < 255 {
            transparent_pixel_count += 1;
        }
    }
    Ok(DecodedPixels {
        mime: "image/png".to_string(),
        width,
        height,
        has_alpha_channel,
        total_pixel_count: total_pixels,
        transparent_pixel_count,
        rgba,
    })
}

fn validate_image_dimensions(width: u32, height: u32) -> Result<u64, ApiError> {
    if width == 0 || height == 0 {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source image has zero dimension")
                .with_detail("reason", "invalid_image")
                .with_detail("field", "source"),
        );
    }
    if width > MAX_SOURCE_DIMENSION || height > MAX_SOURCE_DIMENSION {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "source image exceeds maximum dimension of 8192 pixels",
        )
        .with_detail("reason", "dimension_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_dimension", MAX_SOURCE_DIMENSION)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    let total_pixels = width as u64 * height as u64;
    if total_pixels > MAX_SOURCE_PIXELS {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("source image exceeds maximum pixel count of {MAX_SOURCE_PIXELS}"),
        )
        .with_detail("reason", "pixel_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_pixels", MAX_SOURCE_PIXELS)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    Ok(total_pixels)
}

fn decode_jpeg_bytes(bytes: &[u8]) -> Result<DecodedPixels, ApiError> {
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(still_image_too_large_error());
    }
    use image::ImageDecoder as _;
    let decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).map_err(|error| {
        ApiError::new(
            ErrorCode::InvalidRequest,
            "source is not a valid JPEG image",
        )
        .with_detail("reason", "invalid_jpeg")
        .with_detail("field", "source")
        .with_detail("detail", error.to_string())
    })?;
    let (width, height) = decoder.dimensions();
    let total_pixels = validate_image_dimensions(width, height)?;
    let image = image::DynamicImage::from_decoder(decoder).map_err(|error| {
        ApiError::new(
            ErrorCode::InvalidRequest,
            "source is not a valid JPEG image",
        )
        .with_detail("reason", "invalid_jpeg")
        .with_detail("field", "source")
        .with_detail("detail", error.to_string())
    })?;
    let rgba = image.to_rgba8().into_raw();
    if rgba.len() as u64 != total_pixels * 4 {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "source is not a valid JPEG image",
        )
        .with_detail("reason", "invalid_jpeg")
        .with_detail("field", "source"));
    }
    let transparent_pixel_count = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] < 255)
        .count() as u64;
    Ok(DecodedPixels {
        mime: "image/jpeg".to_string(),
        width,
        height,
        has_alpha_channel: false,
        total_pixel_count: total_pixels,
        transparent_pixel_count,
        rgba,
    })
}

fn decode_psd_bytes(bytes: &[u8]) -> Result<DecodedPixels, ApiError> {
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(still_image_too_large_error());
    }
    if bytes.len() < 26 || !bytes.starts_with(b"8BPS") {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PSD image")
                .with_detail("reason", "invalid_psd")
                .with_detail("field", "source"),
        );
    }
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    let height = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let width = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let total_pixels = validate_image_dimensions(width, height)?;
    let document = psd::Psd::from_bytes(bytes).map_err(|error| {
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PSD image")
            .with_detail("reason", "invalid_psd")
            .with_detail("field", "source")
            .with_detail("detail", error.to_string())
    })?;
    if document.width() != width || document.height() != height {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PSD image")
                .with_detail("reason", "invalid_psd")
                .with_detail("field", "source"),
        );
    }
    let rgba = document.rgba();
    if rgba.len() as u64 != total_pixels * 4 {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PSD image")
                .with_detail("reason", "invalid_psd")
                .with_detail("field", "source"),
        );
    }
    let has_alpha_channel = channels >= 4;
    let transparent_pixel_count = if has_alpha_channel {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] < 255)
            .count() as u64
    } else {
        0
    };
    Ok(DecodedPixels {
        mime: "image/vnd.adobe.photoshop".to_string(),
        width,
        height,
        has_alpha_channel,
        total_pixel_count: total_pixels,
        transparent_pixel_count,
        rgba,
    })
}

fn to_rgba8(
    raw: &[u8],
    color_type: ColorType,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, ApiError> {
    let pixels = width as usize * height as usize;
    let mut rgba = Vec::with_capacity(pixels * 4);
    match color_type {
        ColorType::Rgba => {
            if raw.len() < pixels * 4 {
                return invalid_decoded();
            }
            rgba.extend_from_slice(&raw[..pixels * 4]);
        }
        ColorType::Rgb => {
            if raw.len() < pixels * 3 {
                return invalid_decoded();
            }
            for pixel in raw[..pixels * 3].as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        ColorType::GrayscaleAlpha => {
            if raw.len() < pixels * 2 {
                return invalid_decoded();
            }
            for pixel in raw[..pixels * 2].as_chunks::<2>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        ColorType::Grayscale => {
            if raw.len() < pixels {
                return invalid_decoded();
            }
            for value in raw[..pixels].iter().copied() {
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        ColorType::Indexed => return invalid_decoded(),
    }
    Ok(rgba)
}

/// Validates and decodes a still image file from disk, enforcing all source
/// limits before allocating the pixel buffer.
pub fn inspect_still_image_file(path: &Path, size_bytes: u64) -> Result<DecodedImage, ApiError> {
    if size_bytes > MAX_SOURCE_BYTES {
        return Err(still_image_too_large_error());
    }
    let mut magic = [0u8; 12];
    let mut file = File::open(path).map_err(|error| {
        crate::process::log::error(
            "source_open_failed",
            &[("detail", serde_json::Value::String(error.to_string()))],
        );
        ApiError::new(ErrorCode::Internal, "failed to read source file")
    })?;
    let read = file.read(&mut magic).unwrap_or(0);
    if still_image_mime_from_magic(&magic[..read]) == Some("image/png") {
        let file = File::open(path).map_err(|error| {
            crate::process::log::error(
                "source_open_failed",
                &[("detail", serde_json::Value::String(error.to_string()))],
            );
            ApiError::new(ErrorCode::Internal, "failed to read source file")
        })?;
        let mut reader = BufReader::new(file);
        return inspect_png_reader(&mut reader, size_bytes);
    }
    let bytes = std::fs::read(path).map_err(|error| {
        crate::process::log::error(
            "source_open_failed",
            &[("detail", serde_json::Value::String(error.to_string()))],
        );
        ApiError::new(ErrorCode::Internal, "failed to read source file")
    })?;
    let Some(mime) = still_image_mime_from_magic(&bytes) else {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "only PNG, JPEG and PSD images are supported",
        )
        .with_detail("reason", "unsupported_mime")
        .with_detail("mime", "unknown"));
    };
    Ok(decode_still_image_bytes(mime, &bytes)?.image())
}

/// Validates and decodes a PNG file from disk, enforcing all source limits
/// before allocating the pixel buffer.
pub fn inspect_png_file(path: &Path, size_bytes: u64) -> Result<DecodedImage, ApiError> {
    if size_bytes > MAX_SOURCE_BYTES {
        return Err(still_image_too_large_error());
    }
    let file = File::open(path).map_err(|error| {
        crate::process::log::error(
            "source_open_failed",
            &[("detail", serde_json::Value::String(error.to_string()))],
        );
        ApiError::new(ErrorCode::Internal, "failed to read source file")
    })?;
    let mut reader = BufReader::new(file);
    inspect_png_reader(&mut reader, size_bytes)
}

fn inspect_png_reader<R: Read + Seek>(
    reader: &mut R,
    _size_bytes: u64,
) -> Result<DecodedImage, ApiError> {
    // Check the 8-byte PNG signature before handing bytes to the decoder so
    // other formats report `unsupported_type` instead of a decode error.
    let mut signature = [0u8; 8];
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
    let header_read = read_exact_or_short(reader, &mut signature)?;
    if header_read < signature.len()
        || signature != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    {
        return Err(
            ApiError::new(ErrorCode::UnsupportedType, "only PNG images are supported")
                .with_detail("reason", "unsupported_mime")
                .with_detail("mime", "unknown"),
        );
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;

    let mut decoder = png::Decoder::new(reader);
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut png_reader = decoder.read_info().map_err(|error| {
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PNG image")
            .with_detail("reason", "invalid_png")
            .with_detail("field", "source")
            .with_detail("detail", error.to_string())
    })?;
    let (width, height, color_type, bit_depth, has_trns) = {
        let info = png_reader.info();
        (
            info.width,
            info.height,
            info.color_type,
            info.bit_depth,
            info.trns.is_some(),
        )
    };
    let _ = bit_depth;
    if width == 0 || height == 0 {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "source image has zero dimension")
                .with_detail("reason", "invalid_png")
                .with_detail("field", "source"),
        );
    }
    if width > MAX_SOURCE_DIMENSION || height > MAX_SOURCE_DIMENSION {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "source image exceeds maximum dimension of 8192 pixels",
        )
        .with_detail("reason", "dimension_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_dimension", MAX_SOURCE_DIMENSION)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    let total_pixels = width as u64 * height as u64;
    if total_pixels > MAX_SOURCE_PIXELS {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!("source image exceeds maximum pixel count of {MAX_SOURCE_PIXELS}"),
        )
        .with_detail("reason", "pixel_limit_exceeded")
        .with_detail("field", "source")
        .with_detail("max_pixels", MAX_SOURCE_PIXELS)
        .with_detail("source_width", width)
        .with_detail("source_height", height));
    }
    let has_alpha_channel =
        has_trns || matches!(color_type, ColorType::GrayscaleAlpha | ColorType::Rgba);
    let output_size = png_reader.output_buffer_size();
    let mut buffer = vec![0u8; output_size];
    let frame = png_reader.next_frame(&mut buffer).map_err(|error| {
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PNG image")
            .with_detail("reason", "invalid_png")
            .with_detail("field", "source")
            .with_detail("detail", error.to_string())
    })?;
    if frame.width != width || frame.height != height {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "decoded PNG dimensions do not match header",
        )
        .with_detail("reason", "invalid_png")
        .with_detail("field", "source"));
    }
    let transparent_pixel_count = count_transparent_pixels(
        &buffer[..frame.buffer_size()],
        frame.color_type,
        total_pixels,
    )?;
    Ok(DecodedImage {
        mime: "image/png".to_string(),
        width,
        height,
        has_alpha_channel,
        total_pixel_count: total_pixels,
        transparent_pixel_count,
    })
}

fn read_exact_or_short<R: Read>(reader: &mut R, buffer: &mut [u8]) -> Result<usize, ApiError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "source is not a valid PNG image",
                )
                .with_detail("reason", "invalid_png")
                .with_detail("field", "source"));
            }
        }
    }
    Ok(filled)
}

fn count_transparent_pixels(
    data: &[u8],
    color_type: ColorType,
    total_pixels: u64,
) -> Result<u64, ApiError> {
    let mut transparent = 0u64;
    match color_type {
        ColorType::Rgba => {
            if data.len() < total_pixels as usize * 4 {
                return invalid_decoded();
            }
            let mut index = 3usize;
            for _ in 0..total_pixels {
                if data[index] < 255 {
                    transparent += 1;
                }
                index += 4;
            }
        }
        ColorType::GrayscaleAlpha => {
            if data.len() < total_pixels as usize * 2 {
                return invalid_decoded();
            }
            let mut index = 1usize;
            for _ in 0..total_pixels {
                if data[index] < 255 {
                    transparent += 1;
                }
                index += 2;
            }
        }
        ColorType::Rgb | ColorType::Grayscale => {}
        ColorType::Indexed => {
            // `normalize_to_color8` expands indexed images; seeing it here
            // means the decoder did not honour the transformation.
            return invalid_decoded();
        }
    }
    Ok(transparent)
}

fn invalid_decoded<T>() -> Result<T, ApiError> {
    Err(
        ApiError::new(ErrorCode::InvalidRequest, "source is not a valid PNG image")
            .with_detail("reason", "invalid_png")
            .with_detail("field", "source"),
    )
}

/// Computes SHA-256 of a file streaming in bounded chunks.
pub fn file_sha256(path: &Path) -> std::io::Result<(String, u64)> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    let digest = hasher.finalize();
    Ok((hex::encode(digest), size))
}

pub fn sha256_of_reader(mut reader: impl Read) -> std::io::Result<(String, u64)> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((hex::encode(hasher.finalize()), size))
}

pub fn sha256_hex_of(data: &[u8]) -> String {
    sha256_hex(data)
}

/// Reads a source file once bounded by the import source limit without decoding it.
pub fn read_source_bytes(path: &Path) -> Result<(Vec<u8>, String, u64), ApiError> {
    let mut file =
        File::open(path).map_err(|_| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "failed to read source file"))?;
        if read == 0 {
            break;
        }
        if bytes.len() as u64 + read as u64 > MAX_IMPORT_SOURCE_BYTES {
            return Err(import_too_large_error());
        }
        hasher.update(&buffer[..read]);
        bytes.extend_from_slice(&buffer[..read]);
    }
    let size_bytes = bytes.len() as u64;
    let sha256 = hex::encode(hasher.finalize());
    Ok((bytes, sha256, size_bytes))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn source_pixel_limit_accepts_above_old_cap_and_reports_dimensions() {
        let width = 4096u32;
        let height = 4097u32;
        let rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        let png_bytes = crate::preview::processor::encode_rgba_png(width, height, &rgba)
            .expect("encode large png");
        let decoded = decode_png_bytes(&png_bytes).expect("decode above old pixel cap");
        assert_eq!(decoded.width, width);
        assert_eq!(decoded.height, height);
        assert_eq!(decoded.total_pixel_count, 16_781_312);

        let wide = vec![0u8; 8193 * 4];
        let wide_png =
            crate::preview::processor::encode_rgba_png(8193, 1, &wide).expect("encode wide png");
        let error = decode_png_bytes(&wide_png).expect_err("dimension limit");
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("dimension_limit_exceeded")
        );
        assert_eq!(
            error.details.get("source_width").and_then(Value::as_u64),
            Some(8193)
        );
        assert_eq!(
            error.details.get("source_height").and_then(Value::as_u64),
            Some(1)
        );
    }

    #[test]
    fn decodes_jpeg_and_psd_still_images_with_real_mime() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode(
                &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0],
                2,
                2,
                image::ExtendedColorType::Rgb8,
            )
            .expect("encode jpeg");
        let decoded = decode_still_image_bytes("image/jpeg", &jpeg).expect("decode jpeg");
        assert_eq!(decoded.mime, "image/jpeg");
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert!(!decoded.has_alpha_channel);
        assert_eq!(decoded.rgba.len(), 2 * 2 * 4);

        let mut psd = Vec::new();
        psd.extend_from_slice(b"8BPS");
        psd.extend_from_slice(&[0, 1]);
        psd.extend_from_slice(&[0u8; 6]);
        psd.extend_from_slice(&4u16.to_be_bytes());
        psd.extend_from_slice(&1u32.to_be_bytes());
        psd.extend_from_slice(&1u32.to_be_bytes());
        psd.extend_from_slice(&8u16.to_be_bytes());
        psd.extend_from_slice(&3u16.to_be_bytes());
        psd.extend_from_slice(&0u32.to_be_bytes());
        psd.extend_from_slice(&0u32.to_be_bytes());
        psd.extend_from_slice(&0u32.to_be_bytes());
        psd.extend_from_slice(&0u16.to_be_bytes());
        psd.extend_from_slice(&[10, 20, 30, 128]);
        let decoded = decode_still_image_bytes("image/vnd.adobe.photoshop", &psd)
            .expect("decode minimal psd");
        assert_eq!(decoded.mime, "image/vnd.adobe.photoshop");
        assert_eq!((decoded.width, decoded.height), (1, 1));
        assert!(decoded.has_alpha_channel);
        assert_eq!(decoded.transparent_pixel_count, 1);
    }

    #[test]
    fn decode_cache_reuses_the_rgba_buffer_by_content_hash() {
        let rgba = vec![0x7Fu8; 8 * 8 * 4];
        let png_bytes =
            crate::preview::processor::encode_rgba_png(8, 8, &rgba).expect("encode png");
        let first = decode_png_bytes_cached("cache-test-sha", &png_bytes).expect("first decode");
        let second = decode_png_bytes_cached("cache-test-sha", &png_bytes).expect("cached decode");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.width, 8);
        assert_eq!(first.height, 8);
    }
}
