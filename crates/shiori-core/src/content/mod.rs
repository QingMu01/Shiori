//! Phase 5.1 format adaptation: format registry, content profiles, locatable
//! content units and controlled preview (contract §8.52–§8.54).
//!
//! Format-specific parsers live in `atlas`, `engine`, `text`, `tools` and
//! `model`; the registry-wide pieces are `registry` (descriptors), `detect`
//! (format detection and package parsing), `store` / `profile` (persistence and
//! lazy rebuild), `query`, `preview` and `search_doc`. This file holds the
//! package / parsed-content types and input limits every parser shares.

mod detect;
mod preview;
mod profile;
mod query;
mod registry;
mod search_doc;
mod store;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    AssetClass, ContentDependency, ContentFormatCapabilities, ContentParseState,
    ContentPreviewState, ContentToolView, ContentWarning, FileRole, FrameMapView,
    FrameStructureMode, FrameStructureSummary, SequenceView, TechnicalFacts,
};

pub use self::detect::{
    capability_for, detect_format, mime_for_path_and_bytes, normalize_reference, opaque_content,
    parse_package, resolve_package_dependency,
};
pub(crate) use self::detect::{from_import_warnings, limit_error, warning, warning_with};
pub(crate) use self::preview::{preview, previews_model};
pub use self::profile::neutral_facts;
pub(crate) use self::profile::{ensure_profile, package_files_for_version, replace_timed_units_tx};
pub(crate) use self::query::{capability_for_stored, formats, inspect, read_unit, units};
pub(crate) use self::registry::{asset_class_for_file_ref, asset_class_for_format_id};
pub use self::registry::{asset_class_registry, format_descriptor, format_registry};
pub(crate) use self::search_doc::{
    ContentDocEntry, ModelSearchFacts, content_doc_json, content_doc_json_from_units,
    model_search_facts_from_profile, parse_content_doc_json, repair_missing_content,
    repair_missing_content_for_read, search_format_identity_from_profile,
};
pub(crate) use self::store::{
    TimedUnitInput, delete_content_for_asset_except, insert_parsed_content_tx,
    load_active_profile_views, load_active_units, load_profile_view, load_units_visible,
};

pub(crate) mod atlas;

pub(crate) mod engine;

pub(crate) mod model;

pub(crate) mod text;

pub(crate) mod tools;

// Central content budgets (all limits are enforced before large allocations).
pub const MAX_TEXT_INPUT_BYTES: u64 = 16 * 1024 * 1024;

pub const MAX_STRUCTURED_INPUT_BYTES: u64 = 4 * 1024 * 1024;

pub const MAX_CONTENT_PACKAGE_FILES: usize = 256;

pub const MAX_CONTENT_UNITS: usize = 50_000;

pub const MAX_HTML_NODES: usize = 100_000;

pub const MAX_XML_DEPTH: usize = 256;

pub const MAX_TABLE_CELLS: usize = 100_000;

pub const MAX_TABLE_COLUMNS: usize = 1_024;

pub const MAX_PDF_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

pub const MAX_PDF_PAGES: usize = 2_048;

pub const MAX_PDF_PARAGRAPHS: usize = 50_000;

pub const MAX_ZIP_ENTRIES: usize = 4_096;

pub const MAX_ZIP_UNCOMPRESSED_TOTAL: u64 = 64 * 1024 * 1024;

pub const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;

pub const MAX_ZIP_COMPRESSION_RATIO: u64 = 200;

pub const MAX_ZIP_TEXT_ENTRY_BYTES: u64 = 1024 * 1024;

pub const MAX_ZIP_TEXT_TOTAL_BYTES: u64 = 8 * 1024 * 1024;

pub const MAX_ZIP_TEXT_ENTRIES: usize = 512;

pub const MAX_PREVIEW_CHARS: usize = 4096;

/// MIME types served by the raster still-image pipeline (`previews.get`).
pub fn is_still_image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/vnd.adobe.photoshop"
    )
}

/// Registry format ids served by the still-image pipeline.
pub fn is_still_image_format_id(format_id: &str) -> bool {
    matches!(format_id, "png" | "jpeg" | "psd")
}

/// Registry format id corresponding to a still-image MIME type.
pub fn still_image_format_id(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpeg"),
        "image/vnd.adobe.photoshop" => Some("psd"),
        _ => None,
    }
}

/// One file of a version package as loaded for parsing.
#[derive(Debug, Clone)]
pub struct PackageFile {
    pub role: FileRole,
    pub ordinal: u32,
    /// Package-relative path (`/` separated), used for dependency resolution.
    pub relative_path: String,
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub size_bytes: u64,
    pub technical_facts: TechnicalFacts,
    /// Decoded PNG pixels for image pages/textures. Non-PNG files carry None.
    pub pixels: Option<crate::preview::media::DecodedPixels>,
}

impl PackageFile {
    pub fn width(&self) -> u32 {
        self.pixels.as_ref().map(|pixels| pixels.width).unwrap_or(0)
    }

    pub fn height(&self) -> u32 {
        self.pixels
            .as_ref()
            .map(|pixels| pixels.height)
            .unwrap_or(0)
    }
}

/// A parsed content unit before storage assigns a deterministic unit id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedUnit {
    pub kind: String,
    pub file_role: FileRole,
    #[serde(default)]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub locator: Value,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub metadata: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedContent {
    pub asset_class: AssetClass,
    pub format_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub parser_id: String,
    pub parser_version: String,
    pub parse_state: ContentParseState,
    pub preview_state: ContentPreviewState,
    #[serde(default)]
    pub statistics: Value,
    #[serde(default)]
    pub warnings: Vec<ContentWarning>,
    #[serde(default)]
    pub dependencies: Vec<ContentDependency>,
    #[serde(default)]
    pub tools: Vec<ContentToolView>,
    #[serde(default)]
    pub limitations: Vec<String>,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sequence: Option<String>,
    pub frame_structure_summary: FrameStructureSummary,
    #[serde(default)]
    pub units: Vec<ParsedUnit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<shiori_api::TimedTrackView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_frames: Vec<crate::timed::StoredMediaFrame>,
}

impl ParsedContent {
    pub fn new(
        asset_class: AssetClass,
        format_id: &str,
        subtype: Option<&str>,
        parser_id: &str,
        parser_version: &str,
    ) -> Self {
        let (frame_map, sequences, default_sequence, summary) =
            crate::assets::frames::empty_non_frame_structure(FrameStructureMode::None);
        Self {
            asset_class,
            format_id: format_id.to_string(),
            format_version: None,
            subtype: subtype.map(str::to_string),
            parser_id: parser_id.to_string(),
            parser_version: parser_version.to_string(),
            parse_state: ContentParseState::Parsed,
            preview_state: ContentPreviewState::Ready,
            statistics: json!({}),
            warnings: Vec::new(),
            dependencies: Vec::new(),
            tools: Vec::new(),
            limitations: Vec::new(),
            frame_map,
            sequences,
            default_sequence,
            frame_structure_summary: summary,
            units: Vec::new(),
            tracks: Vec::new(),
            media_frames: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FormatDescriptor {
    pub format_id: &'static str,
    pub display_name: &'static str,
    pub asset_class: AssetClass,
    pub subtype: Option<&'static str>,
    pub supported_versions: &'static [&'static str],
    pub extensions: &'static [&'static str],
    pub mime_types: &'static [&'static str],
    pub parser_id: &'static str,
    pub parser_version: &'static str,
    pub capabilities: ContentFormatCapabilities,
    pub tool_ids: &'static [&'static str],
    pub required_tools: &'static [&'static str],
    pub limitations: &'static [&'static str],
}

#[cfg(test)]
mod tests {
    use super::detect::detect_format_id_by_magic;
    use super::*;

    #[test]
    fn media_magic_drives_mime_and_format_detection() {
        let wav = b"RIFF\x24\x00\x00\x00WAVEfmt ";
        let mp4 = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00";
        let m4a = b"\x00\x00\x00\x18ftypM4A \x00\x00\x00\x00";
        let mov = b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00";
        let ogg = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00";
        let mp3 = b"ID3\x04\x00\x00\x00\x00\x00\x00";
        let flac = b"fLaC\x00\x00\x00\x22";
        let mkv = b"\x1A\x45\xDF\xA3\x01\x00\x00\x00\x00\x00\x00\x1F";
        let webm = b"\x1A\x45\xDF\xA3\x9F\x42\x86\x81\x01\x42\x82\x84webm";
        for (path, bytes, mime, format_id) in [
            ("media/sample.bin", wav.as_slice(), "audio/wav", "wav"),
            ("media/sample.unknown", mp4.as_slice(), "video/mp4", "mp4"),
            ("media/sample", m4a.as_slice(), "audio/mp4", "m4a"),
            ("media/sample", mov.as_slice(), "video/quicktime", "mov"),
            ("media/sample.dat", ogg.as_slice(), "audio/ogg", "ogg"),
            ("media/sample.dat", mp3.as_slice(), "audio/mpeg", "mp3"),
            ("media/sample.dat", flac.as_slice(), "audio/flac", "flac"),
            (
                "media/sample.dat",
                mkv.as_slice(),
                "video/x-matroska",
                "mkv",
            ),
            ("media/sample.dat", webm.as_slice(), "video/webm", "webm"),
        ] {
            assert_eq!(mime_for_path_and_bytes(path, bytes), mime, "{path}");
            assert_eq!(detect_format_id_by_magic(bytes), Some(format_id), "{path}");
        }
        assert_eq!(
            mime_for_path_and_bytes("media/clip.mkv", b"not a real mkv"),
            "video/x-matroska"
        );
    }

    #[test]
    fn asset_class_hints_cover_non_frame_formats() {
        assert_eq!(
            asset_class_for_file_ref("clip.mkv", None, "video/x-matroska"),
            AssetClass::TimedMedia
        );
        assert_eq!(
            asset_class_for_file_ref("clip.bin", None, "video/x-matroska"),
            AssetClass::TimedMedia
        );
        assert_eq!(
            asset_class_for_file_ref("note.md", None, "text/markdown"),
            AssetClass::Document
        );
        assert_eq!(
            asset_class_for_file_ref("archive.zip", None, "application/zip"),
            AssetClass::Bundle
        );
        assert_eq!(
            asset_class_for_file_ref("unknown.bin", None, "application/octet-stream"),
            AssetClass::Opaque
        );
        assert_eq!(
            asset_class_for_file_ref("atlas/frame.atlas", None, "text/plain"),
            AssetClass::FrameSequence
        );
        assert_eq!(
            asset_class_for_file_ref("image.png", None, "image/png"),
            AssetClass::StaticImage
        );
        assert_eq!(
            asset_class_for_file_ref("image.jpg", None, "image/jpeg"),
            AssetClass::StaticImage
        );
        assert_eq!(
            asset_class_for_file_ref("image.psd", None, "image/vnd.adobe.photoshop"),
            AssetClass::StaticImage
        );
        assert_eq!(
            asset_class_for_file_ref("atlas/frame.tpsheet", None, "application/json"),
            AssetClass::FrameSequence
        );
        assert_eq!(
            asset_class_for_file_ref("model.pmx", None, "application/octet-stream"),
            AssetClass::Model
        );
        assert_eq!(
            mime_for_path_and_bytes("image.jpg", b"\xff\xd8\xff\xe0"),
            "image/jpeg"
        );
        assert_eq!(
            mime_for_path_and_bytes("image.psd", b"8BPS"),
            "image/vnd.adobe.photoshop"
        );
        assert_eq!(
            mime_for_path_and_bytes("sheet.tpsheet", b"{}"),
            "application/json"
        );
    }
}
