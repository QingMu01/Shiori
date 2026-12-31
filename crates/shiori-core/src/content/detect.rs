//! Format detection by magic / file name and package parsing into content units.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentCapabilityView, ContentParseState, ContentPreviewState,
    ContentWarning, ErrorCode,
};

use super::registry::{ALL_FORMATS, format_descriptor};
use super::{FormatDescriptor, PackageFile, ParsedContent, atlas, engine, model, text};

pub(crate) fn warning(code: &str, message: impl Into<String>) -> ContentWarning {
    ContentWarning {
        code: code.to_string(),
        message: message.into(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn from_import_warnings(
    warnings: Vec<shiori_api::ImportWarning>,
) -> Vec<ContentWarning> {
    warnings
        .into_iter()
        .map(|warning| ContentWarning {
            code: warning.code,
            message: warning.message,
            details: warning.details,
        })
        .collect()
}

pub(crate) fn warning_with(
    code: &str,
    message: impl Into<String>,
    details: Value,
) -> ContentWarning {
    let mut map = BTreeMap::new();
    if let Value::Object(object) = details {
        for (key, value) in object {
            map.insert(key, value);
        }
    }
    ContentWarning {
        code: code.to_string(),
        message: message.into(),
        details: map,
    }
}

pub(crate) fn limit_error(
    reason: &str,
    message: impl Into<String>,
    limit: impl Into<Value>,
) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", "content_limit_exceeded")
        .with_detail("limit", reason.to_string())
        .with_detail("limit_value", limit.into())
        .with_detail("field", "source")
}

pub(super) fn detect_format_id_by_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpeg")
    } else if bytes.starts_with(b"8BPS") {
        Some("psd")
    } else if bytes.starts_with(b"%PDF-") {
        Some("pdf")
    } else if bytes.starts_with(b"PK\x03\x04") {
        Some("zip")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        Some("wav")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"AVI ") {
        Some("avi")
    } else if bytes.starts_with(b"OggS") {
        Some("ogg")
    } else if bytes.starts_with(b"fLaC") {
        Some("flac")
    } else if bytes.starts_with(b"\x1A\x45\xDF\xA3") {
        if bytes.windows(4).any(|window| window == b"webm") {
            Some("webm")
        } else {
            Some("mkv")
        }
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        Some("mp3")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        Some(match &bytes[8..12] {
            b"M4A " | b"M4B " => "m4a",
            b"qt  " => "mov",
            _ => "mp4",
        })
    } else if bytes.starts_with(b"glTF") {
        Some("glb")
    } else if bytes.starts_with(b"MOC3") {
        Some("moc3")
    } else if bytes.starts_with(b"Kaydara FBX Binary  \x00\x1a\x00") {
        Some("fbx")
    } else if bytes.starts_with(b"BLENDER") {
        Some("blend")
    } else {
        None
    }
}

fn mime_for_format_id(format_id: &str) -> Option<&'static str> {
    let descriptor = format_descriptor(format_id)?;
    if format_id == "ogg" {
        return Some("audio/ogg");
    }
    descriptor.mime_types.first().copied()
}

pub fn mime_for_path_and_bytes(path: &str, bytes: &[u8]) -> String {
    let lower = path.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or("");
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".to_string();
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".to_string();
    }
    if bytes.starts_with(b"8BPS") {
        return "image/vnd.adobe.photoshop".to_string();
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf".to_string();
    }
    if bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x06\x06")
    {
        return "application/zip".to_string();
    }
    match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "psd" => "image/vnd.adobe.photoshop",
        "json" | "tpsheet" => "application/json",
        "md" | "markdown" => "text/markdown",
        "txt" | "text" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "svg" => "image/svg+xml",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "srt" => "application/x-subrip",
        "vtt" => "text/vtt",
        "ass" | "ssa" => "text/x-ssa",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "atlas" => "text/plain",
        "tres" => "text/plain",
        "meta" => "text/plain",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "gltf" => "model/gltf+json",
        "glb" => "model/gltf-binary",
        "obj" => "model/obj",
        "skel" | "moc3" | "fbx" | "blend" => "application/octet-stream",
        "xml" => "application/xml",
        "yaml" | "yml" => "text/yaml",
        _ => {
            if let Some(format_id) = detect_format_id_by_magic(bytes)
                && let Some(mime) = mime_for_format_id(format_id)
            {
                return mime.to_string();
            }
            let prefix = &bytes[..bytes.len().min(64)];
            if prefix.is_empty() {
                "application/octet-stream"
            } else if prefix.iter().all(|byte| {
                *byte == b'\n'
                    || *byte == b'\r'
                    || *byte == b'\t'
                    || (0x20..0x7f).contains(byte)
                    || *byte >= 0x80
            }) {
                "text/plain"
            } else {
                "application/octet-stream"
            }
        }
    }
    .to_string()
}

/// Detects the content format of the primary file and package shape without
/// running external tools.
pub fn detect_format(primary: &PackageFile, files: &[PackageFile]) -> &'static FormatDescriptor {
    let lower = primary.relative_path.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or("");
    if primary.mime == "image/png" || extension == "png" {
        // PNG primary files are handled by the legacy image pipeline; the
        // descriptor is only used for capability synthesis.
        return opaque_descriptor();
    }
    if crate::content::is_still_image_mime(&primary.mime)
        || matches!(extension, "jpg" | "jpeg" | "psd")
    {
        let format_id = if matches!(extension, "jpg" | "jpeg") {
            "jpeg"
        } else {
            "psd"
        };
        return format_descriptor(format_id).unwrap_or_else(opaque_descriptor);
    }
    match extension {
        "json" => {
            if let Ok(text) = decode_utf8_lossy_json(&primary.bytes)
                && let Ok(value) = serde_json::from_str::<Value>(&text)
            {
                if let Some(format_id) = model::model_format_for_json(&value) {
                    return format_descriptor(format_id).unwrap_or_else(opaque_descriptor);
                }
                if atlas::looks_like_aseprite(&value) {
                    return format_descriptor("aseprite_json").unwrap_or_else(opaque_descriptor);
                }
                if atlas::looks_like_texture_packer(&value) {
                    return format_descriptor("texture_packer_json")
                        .unwrap_or_else(opaque_descriptor);
                }
                if atlas::looks_like_tpsheet(&value) {
                    return format_descriptor("tpsheet").unwrap_or_else(opaque_descriptor);
                }
            }
            format_descriptor("json_document").unwrap_or_else(opaque_descriptor)
        }
        "atlas" => atlas::detect_atlas_format(primary, files),
        "tpsheet" => format_descriptor("tpsheet").unwrap_or_else(opaque_descriptor),
        "tres" => format_descriptor("godot_tres").unwrap_or_else(opaque_descriptor),
        "meta" => format_descriptor("unity_meta").unwrap_or_else(opaque_descriptor),
        "md" | "markdown" => format_descriptor("markdown").unwrap_or_else(opaque_descriptor),
        "csv" => format_descriptor("csv").unwrap_or_else(opaque_descriptor),
        "tsv" => format_descriptor("tsv").unwrap_or_else(opaque_descriptor),
        "srt" => format_descriptor("srt").unwrap_or_else(opaque_descriptor),
        "vtt" => format_descriptor("webvtt").unwrap_or_else(opaque_descriptor),
        "ass" | "ssa" => format_descriptor("ass").unwrap_or_else(opaque_descriptor),
        "html" | "htm" => format_descriptor("html").unwrap_or_else(opaque_descriptor),
        "svg" => format_descriptor("svg").unwrap_or_else(opaque_descriptor),
        "pdf" => format_descriptor("pdf").unwrap_or_else(opaque_descriptor),
        "zip" => format_descriptor("zip").unwrap_or_else(opaque_descriptor),
        "txt" | "text" | "log" => format_descriptor("plain_text").unwrap_or_else(opaque_descriptor),
        "xml" => format_descriptor("svg").unwrap_or_else(opaque_descriptor),
        "mp4" | "m4v" => format_descriptor("mp4").unwrap_or_else(opaque_descriptor),
        "mov" => format_descriptor("mov").unwrap_or_else(opaque_descriptor),
        "webm" => format_descriptor("webm").unwrap_or_else(opaque_descriptor),
        "mkv" => format_descriptor("mkv").unwrap_or_else(opaque_descriptor),
        "avi" => format_descriptor("avi").unwrap_or_else(opaque_descriptor),
        "ogg" => format_descriptor("ogg").unwrap_or_else(opaque_descriptor),
        "wav" => format_descriptor("wav").unwrap_or_else(opaque_descriptor),
        "mp3" => format_descriptor("mp3").unwrap_or_else(opaque_descriptor),
        "flac" => format_descriptor("flac").unwrap_or_else(opaque_descriptor),
        "m4a" => format_descriptor("m4a").unwrap_or_else(opaque_descriptor),
        "aac" => format_descriptor("aac").unwrap_or_else(opaque_descriptor),
        "gltf" => format_descriptor("gltf_json").unwrap_or_else(opaque_descriptor),
        "glb" => format_descriptor("glb").unwrap_or_else(opaque_descriptor),
        "obj" => format_descriptor("obj").unwrap_or_else(opaque_descriptor),
        "skel" => format_descriptor("spine_skel").unwrap_or_else(opaque_descriptor),
        "moc3" => format_descriptor("moc3").unwrap_or_else(opaque_descriptor),
        "fbx" => format_descriptor("fbx").unwrap_or_else(opaque_descriptor),
        "blend" => format_descriptor("blend").unwrap_or_else(opaque_descriptor),
        "pmx" => format_descriptor("pmx").unwrap_or_else(opaque_descriptor),
        _ => {
            if let Some(format_id) = detect_format_id_by_magic(&primary.bytes) {
                if format_id == "png" {
                    opaque_descriptor()
                } else {
                    format_descriptor(format_id).unwrap_or_else(opaque_descriptor)
                }
            } else if primary.mime.starts_with("image/") && primary.mime != "image/svg+xml" {
                opaque_descriptor()
            } else if primary.mime.starts_with("text/") {
                format_descriptor("plain_text").unwrap_or_else(opaque_descriptor)
            } else {
                opaque_descriptor()
            }
        }
    }
}

fn opaque_descriptor() -> &'static FormatDescriptor {
    format_descriptor("opaque").unwrap_or(&ALL_FORMATS[ALL_FORMATS.len() - 1])
}

fn decode_utf8_lossy_json(bytes: &[u8]) -> Result<String, ()> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| ())
}

/// Resolves a descriptor-relative dependency path against the package files.
pub fn resolve_package_dependency<'a>(
    files: &'a [PackageFile],
    primary: &PackageFile,
    reference: &str,
) -> Option<&'a PackageFile> {
    let normalized_reference = normalize_reference(reference)
        .or_else(|| Some(reference.trim().to_string()))
        .unwrap_or_default();
    if normalized_reference.is_empty() {
        return None;
    }
    // Exact package-relative path match first.
    if let Some(file) = files
        .iter()
        .find(|file| file.relative_path == normalized_reference)
    {
        return Some(file);
    }
    // Resolve relative to the descriptor's directory.
    let parent = primary
        .relative_path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    let joined = if parent.is_empty() {
        normalized_reference.clone()
    } else {
        normalize_reference(&format!("{parent}/{normalized_reference}")).unwrap_or_default()
    };
    if !joined.is_empty()
        && let Some(file) = files.iter().find(|file| file.relative_path == joined)
    {
        return Some(file);
    }
    // Fall back to a unique basename match (common in export packages).
    let basename = normalized_reference.rsplit('/').next().unwrap_or("");
    if !basename.is_empty() {
        let mut matches = files.iter().filter(|file| {
            file.relative_path.rsplit('/').next().unwrap_or("") == basename || file.name == basename
        });
        let first = matches.next()?;
        if matches.next().is_none() {
            return Some(first);
        }
    }
    None
}

pub fn normalize_reference(reference: &str) -> Option<String> {
    let reference = reference.trim().replace('\\', "/");
    if reference.is_empty() || reference.starts_with('/') || reference.contains('\0') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in reference.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            segments.pop()?;
        } else {
            segments.push(segment);
        }
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

/// Parses a complete imported package in memory (no database lock is held).
pub fn parse_package(
    primary: &PackageFile,
    files: &[PackageFile],
    temp_dir: &Path,
) -> Result<ParsedContent, ApiError> {
    if primary.pixels.is_some() || crate::content::is_still_image_mime(&primary.mime) {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "still images use the frame preview pipeline",
        )
        .with_detail("reason", "unsupported_mime")
        .with_detail("mime", primary.mime.clone()));
    }
    let descriptor = detect_format(primary, files);
    match descriptor.format_id {
        "aseprite_json" => atlas::parse_aseprite(primary, files),
        "texture_packer_json" => atlas::parse_texture_packer(primary, files),
        "tpsheet" => atlas::parse_tpsheet(primary, files),
        "libgdx_atlas" => atlas::parse_libgdx_atlas(primary, files),
        "spine_atlas" => atlas::parse_spine_atlas(primary, files),
        "godot_tres" => engine::parse_godot_tres(primary, files),
        "unity_meta" => engine::parse_unity_meta(primary, files),
        "plain_text" | "json_document" | "markdown" | "html" | "svg" | "pdf" => {
            text::parse_document(descriptor, primary, temp_dir)
        }
        "csv" | "tsv" => text::parse_delimited(descriptor, primary),
        "srt" | "webvtt" | "ass" => text::parse_subtitles(descriptor, primary),
        "zip" => text::parse_zip(primary, temp_dir),
        "mp4" | "mov" | "webm" | "mkv" | "avi" | "ogg" | "wav" | "mp3" | "flac" | "m4a" | "aac" => {
            crate::timed::parse_timed_media(descriptor, primary, files, temp_dir)
        }
        "gltf_json" | "glb" | "obj" | "spine_skeleton" | "live2d_model3" | "spine_skel"
        | "moc3" | "fbx" | "blend" => model::parse_package_model(descriptor, primary, files),
        _ => Ok(opaque_content(primary)),
    }
}

pub fn opaque_content(primary: &PackageFile) -> ParsedContent {
    let mut parsed = ParsedContent::new(
        AssetClass::Opaque,
        "opaque",
        Some("opaque"),
        "shiori-opaque",
        "1",
    );
    parsed.parse_state = ContentParseState::Unsupported;
    parsed.preview_state = ContentPreviewState::Unsupported;
    parsed.statistics = json!({
        "primary_mime": primary.mime,
        "primary_size_bytes": primary.size_bytes,
        "primary_sha256": primary.sha256,
    });
    parsed.warnings.push(warning(
        "unsupported_format",
        format!(
            "no content parser is registered for {}; the source file remains readable and exportable",
            primary.relative_path
        ),
    ));
    parsed.limitations = vec![
        "parse_and_locations_unavailable".to_string(),
        "source_read_and_export_available".to_string(),
    ];
    parsed
}

pub fn capability_for(parsed: &ParsedContent) -> ContentCapabilityView {
    let descriptor = format_descriptor(&parsed.format_id);
    let supported =
        parsed.parse_state != ContentParseState::Unsupported || parsed.format_id != "opaque";
    let (supported_versions, limitations, preview_via) = match descriptor {
        Some(desc) => {
            let mut limits: Vec<String> = desc
                .limitations
                .iter()
                .map(|value| (*value).to_string())
                .collect();
            for limit in &parsed.limitations {
                if !limits.contains(limit) {
                    limits.push(limit.clone());
                }
            }
            let preview_via = if desc.capabilities.frames {
                Some("previews.get".to_string())
            } else if desc.asset_class == AssetClass::TimedMedia {
                Some("previews.timed".to_string())
            } else if desc.asset_class == AssetClass::Model {
                if desc.capabilities.preview {
                    Some("previews.model".to_string())
                } else {
                    Some("content.preview".to_string())
                }
            } else {
                None
            };
            (
                desc.supported_versions
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
                limits,
                preview_via,
            )
        }
        None => (Vec::new(), parsed.limitations.clone(), None),
    };
    let message = match parsed.parse_state {
        ContentParseState::Parsed => "format parsed with locatable content".to_string(),
        ContentParseState::Partial => {
            "format parsed with warnings; some content may be unavailable".to_string()
        }
        ContentParseState::Unsupported => {
            "unsupported format; source bytes are readable and exportable".to_string()
        }
        ContentParseState::ToolMissing => {
            "format recognized but a required external tool is not available".to_string()
        }
        ContentParseState::Failed => {
            "format parser failed; source bytes remain readable".to_string()
        }
    };
    ContentCapabilityView {
        supported,
        asset_class: parsed.asset_class,
        format_id: parsed.format_id.clone(),
        format_version: parsed.format_version.clone(),
        subtype: parsed.subtype.clone(),
        parse_state: parsed.parse_state,
        preview_state: parsed.preview_state,
        supported_versions,
        limitations,
        tools: parsed.tools.clone(),
        preview_via,
        message,
    }
}
