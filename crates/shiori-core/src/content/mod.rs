//! Phase 5.1 format adaptation: format registry, content profiles, locatable
//! content units, controlled previews and the `content.*` query methods.

pub(crate) mod atlas;
pub(crate) mod engine;
pub(crate) mod model;
pub(crate) mod text;
pub(crate) mod tools;

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentCapabilityView, ContentClassInfo, ContentDependency,
    ContentFormatCapabilities, ContentFormatInfo, ContentFormatsResult, ContentInspectParams,
    ContentInspectResult, ContentParseState, ContentPreviewKind, ContentPreviewParams,
    ContentPreviewResult, ContentPreviewState, ContentProfileView, ContentReadUnitParams,
    ContentReadUnitResult, ContentToolView, ContentUnitView, ContentUnitsPage, ContentUnitsParams,
    ContentUnitsSummary, ContentWarning, ErrorCode, FileRefView, FileRole, FrameMapView,
    FrameStructureMode, FrameStructureSummary, ProcessorRef, SequenceView, TechnicalFacts,
};

use crate::assets::{self, VersionRow};
use crate::auth::sha256_hex;
use crate::db;
use crate::dispatch::AuthContext;
use crate::params;
use crate::state::CoreState;
use crate::store;
use crate::time::now_rfc3339;

// Central content budgets (all limits are enforced before large allocations).
pub const MAX_TEXT_INPUT_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_STRUCTURED_INPUT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_CONTENT_PACKAGE_FILES: usize = 128;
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
    pub pixels: Option<crate::media::DecodedPixels>,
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
            crate::frames::empty_non_frame_structure(FrameStructureMode::None);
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

const ALL_FORMATS: &[FormatDescriptor] = &[
    FormatDescriptor {
        format_id: "png",
        display_name: "PNG image / frame map",
        asset_class: AssetClass::StaticImage,
        subtype: Some("frames"),
        supported_versions: &["1.0"],
        extensions: &["png"],
        mime_types: &["image/png"],
        parser_id: "shiori-png-frames",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "PNG assets use the existing frame map/preview pipeline; content units are not generated",
        ],
    },
    FormatDescriptor {
        format_id: "aseprite_json",
        display_name: "Aseprite JSON spritesheet",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("aseprite_json"),
        supported_versions: &["1.x"],
        extensions: &["json"],
        mime_types: &["application/json"],
        parser_id: "shiori-aseprite-json",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["frame geometry and named tags map onto FrameMap/Sequence"],
    },
    FormatDescriptor {
        format_id: "texture_packer_json",
        display_name: "TexturePacker JSON spritesheet",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("texture_packer_json"),
        supported_versions: &["1.x"],
        extensions: &["json"],
        mime_types: &["application/json"],
        parser_id: "shiori-texture-packer-json",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["normalized pivot is converted to untrimmed frame pixel coordinates"],
    },
    FormatDescriptor {
        format_id: "libgdx_atlas",
        display_name: "LibGDX texture atlas",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("libgdx_atlas"),
        supported_versions: &["classic"],
        extensions: &["atlas"],
        mime_types: &["text/plain"],
        parser_id: "shiori-libgdx-atlas",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "multi-page atlases use texture ordinal per page",
            "regions sharing a name with `index >= 0` form a named sequence ordered by index",
            "nine-patch `index: -1` and `split`/`pad` values are validated and recorded in profile statistics but are not mapped to FrameMap geometry",
        ],
    },
    FormatDescriptor {
        format_id: "spine_atlas",
        display_name: "Spine texture atlas",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("spine_atlas"),
        supported_versions: &["3.8", "4.x"],
        extensions: &["atlas"],
        mime_types: &["text/plain"],
        parser_id: "shiori-spine-atlas",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "duplicate region names are disambiguated with a `#<n>` frame key suffix",
            "only 0 and 90 degree region rotation maps to `rotated`; other `rotate`/`degrees` values are rejected as `unsupported_atlas_rotation`",
            "skeleton and animation assembly belongs to phase 5.3",
        ],
    },
    FormatDescriptor {
        format_id: "godot_tres",
        display_name: "Godot 3/4 text resource (.tres)",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("godot_tres"),
        supported_versions: &["3", "4"],
        extensions: &["tres"],
        mime_types: &["text/plain"],
        parser_id: "shiori-godot-tres",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["res:// dependencies must be included in the import file package"],
    },
    FormatDescriptor {
        format_id: "unity_meta",
        display_name: "Unity 2019.4+ spritesheet .meta",
        asset_class: AssetClass::FrameSequence,
        subtype: Some("unity_meta"),
        supported_versions: &["2019.4+"],
        extensions: &["meta"],
        mime_types: &["text/plain"],
        parser_id: "shiori-unity-meta",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: true,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "sprites use a default sequence of 12 FPS looping forward",
            "the sibling texture must be included in the import file package",
        ],
    },
    FormatDescriptor {
        format_id: "plain_text",
        display_name: "Plain UTF-8/UTF-16 text",
        asset_class: AssetClass::Document,
        subtype: Some("plain_text"),
        supported_versions: &["utf-8", "utf-16le", "utf-16be"],
        extensions: &["txt", "text", "log"],
        mime_types: &["text/plain"],
        parser_id: "shiori-plain-text",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["paragraph locators use decoded UTF-8 byte offsets"],
    },
    FormatDescriptor {
        format_id: "json_document",
        display_name: "JSON document",
        asset_class: AssetClass::Document,
        subtype: Some("json_document"),
        supported_versions: &["utf-8", "utf-16"],
        extensions: &["json"],
        mime_types: &["application/json"],
        parser_id: "shiori-json-document",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["non-atlas JSON is indexed as static text without executing content"],
    },
    FormatDescriptor {
        format_id: "markdown",
        display_name: "Markdown document",
        asset_class: AssetClass::Document,
        subtype: Some("markdown"),
        supported_versions: &["commonmark-subset"],
        extensions: &["md", "markdown"],
        mime_types: &["text/markdown"],
        parser_id: "shiori-markdown",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["headings and paragraphs are extracted; raw HTML is treated as text"],
    },
    FormatDescriptor {
        format_id: "csv",
        display_name: "CSV table (RFC 4180)",
        asset_class: AssetClass::Document,
        subtype: Some("csv"),
        supported_versions: &["rfc4180"],
        extensions: &["csv"],
        mime_types: &["text/csv"],
        parser_id: "shiori-csv",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["cells are located by sheet, row and column indices"],
    },
    FormatDescriptor {
        format_id: "tsv",
        display_name: "TSV table",
        asset_class: AssetClass::Document,
        subtype: Some("tsv"),
        supported_versions: &["1"],
        extensions: &["tsv"],
        mime_types: &["text/tab-separated-values"],
        parser_id: "shiori-tsv",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["cells are located by sheet, row and column indices"],
    },
    FormatDescriptor {
        format_id: "srt",
        display_name: "SubRip subtitles (SRT)",
        asset_class: AssetClass::Document,
        subtype: Some("srt"),
        supported_versions: &["srt"],
        extensions: &["srt"],
        mime_types: &["application/x-subrip"],
        parser_id: "shiori-srt",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["cue locators carry millisecond start/end times"],
    },
    FormatDescriptor {
        format_id: "webvtt",
        display_name: "WebVTT subtitles",
        asset_class: AssetClass::Document,
        subtype: Some("webvtt"),
        supported_versions: &["vtt"],
        extensions: &["vtt"],
        mime_types: &["text/vtt"],
        parser_id: "shiori-webvtt",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["cue payloads are returned as static text without cue settings"],
    },
    FormatDescriptor {
        format_id: "ass",
        display_name: "Advanced SubStation Alpha (ASS)",
        asset_class: AssetClass::Document,
        subtype: Some("ass"),
        supported_versions: &["v4+", "v4.00+"],
        extensions: &["ass", "ssa"],
        mime_types: &["text/x-ssa"],
        parser_id: "shiori-ass",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["override tags are stripped from searchable cue text"],
    },
    FormatDescriptor {
        format_id: "html",
        display_name: "HTML document (static text only)",
        asset_class: AssetClass::Document,
        subtype: Some("html"),
        supported_versions: &["html5-subset"],
        extensions: &["html", "htm"],
        mime_types: &["text/html"],
        parser_id: "shiori-html",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "scripts, styles, frames, embeds and event attributes are stripped",
            "external references are never fetched",
        ],
    },
    FormatDescriptor {
        format_id: "svg",
        display_name: "SVG document (static text only)",
        asset_class: AssetClass::Document,
        subtype: Some("svg"),
        supported_versions: &["1.1", "2.0"],
        extensions: &["svg"],
        mime_types: &["image/svg+xml"],
        parser_id: "shiori-svg",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "scripts, styles, event attributes and external references are stripped",
            "raw SVG markup is never sent to previews",
        ],
    },
    FormatDescriptor {
        format_id: "pdf",
        display_name: "PDF document",
        asset_class: AssetClass::Document,
        subtype: Some("pdf"),
        supported_versions: &["1.4", "1.5", "1.6", "1.7", "2.0"],
        extensions: &["pdf"],
        mime_types: &["application/pdf"],
        parser_id: "shiori-pdf",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &["pdftotext"],
        required_tools: &["pdftotext"],
        limitations: &[
            "text extraction requires the pdftotext tool",
            "encrypted PDFs are rejected; page locators come from extracted text",
        ],
    },
    FormatDescriptor {
        format_id: "zip",
        display_name: "ZIP / ZIP64 archive",
        asset_class: AssetClass::Bundle,
        subtype: Some("zip"),
        supported_versions: &["zip", "zip64"],
        extensions: &["zip"],
        mime_types: &["application/zip"],
        parser_id: "shiori-zip",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &["unzip"],
        required_tools: &["unzip"],
        limitations: &[
            "encrypted archives, symlinks, path traversal and nested archives are rejected",
            "text entry extraction requires the unzip tool",
        ],
    },
    FormatDescriptor {
        format_id: "mp4",
        display_name: "MP4 / ISO BMFF media",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("video"),
        supported_versions: &["isobmff"],
        extensions: &["mp4", "m4v"],
        mime_types: &["video/mp4"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "mov",
        display_name: "QuickTime movie",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("video"),
        supported_versions: &["quicktime"],
        extensions: &["mov"],
        mime_types: &["video/quicktime"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "webm",
        display_name: "WebM media",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("video"),
        supported_versions: &["webm"],
        extensions: &["webm"],
        mime_types: &["video/webm"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "mkv",
        display_name: "Matroska media",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("video"),
        supported_versions: &["matroska"],
        extensions: &["mkv"],
        mime_types: &["video/x-matroska"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "avi",
        display_name: "AVI media",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("video"),
        supported_versions: &["avi"],
        extensions: &["avi"],
        mime_types: &["video/x-msvideo"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "ogg",
        display_name: "Ogg media",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("media"),
        supported_versions: &["ogg"],
        extensions: &["ogg"],
        mime_types: &["audio/ogg", "video/ogg"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "wav",
        display_name: "RIFF WAVE audio",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("audio"),
        supported_versions: &["wav"],
        extensions: &["wav"],
        mime_types: &["audio/wav"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "mp3",
        display_name: "MPEG audio",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("audio"),
        supported_versions: &["mp3"],
        extensions: &["mp3"],
        mime_types: &["audio/mpeg"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "flac",
        display_name: "FLAC audio",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("audio"),
        supported_versions: &["flac"],
        extensions: &["flac"],
        mime_types: &["audio/flac"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "m4a",
        display_name: "MP4 audio",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("audio"),
        supported_versions: &["isobmff"],
        extensions: &["m4a"],
        mime_types: &["audio/mp4"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "aac",
        display_name: "AAC audio",
        asset_class: AssetClass::TimedMedia,
        subtype: Some("audio"),
        supported_versions: &["adts"],
        extensions: &["aac"],
        mime_types: &["audio/aac"],
        parser_id: "shiori-ffprobe",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &["ffmpeg", "ffprobe"],
        required_tools: &["ffmpeg", "ffprobe"],
        limitations: &[
            "tracks are probed with ffprobe and frame sampling uses previews.timed",
            "audio audition uses content.audition; transcription runs as an analysis task",
        ],
    },
    FormatDescriptor {
        format_id: "gltf_json",
        display_name: "glTF 2.0 JSON model",
        asset_class: AssetClass::Model,
        subtype: Some("gltf"),
        supported_versions: &["2.0"],
        extensions: &["gltf"],
        mime_types: &["model/gltf+json"],
        parser_id: "shiori-gltf",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "glTF external buffers are hard dependencies; missing textures are soft warnings",
            "Draco/meshopt compression and other extensions are reported as warnings and not decoded",
            "built-in preview rasterizes triangles with base color and PNG textures only",
        ],
    },
    FormatDescriptor {
        format_id: "glb",
        display_name: "glTF 2.0 binary (GLB)",
        asset_class: AssetClass::Model,
        subtype: Some("gltf"),
        supported_versions: &["2.0"],
        extensions: &["glb"],
        mime_types: &["model/gltf-binary"],
        parser_id: "shiori-gltf",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "GLB JSON+BIN chunk boundaries, accessor ranges and buffer lengths are validated",
            "Draco/meshopt compression and other extensions are reported as warnings and not decoded",
            "built-in preview rasterizes triangles with base color and PNG textures only",
        ],
    },
    FormatDescriptor {
        format_id: "obj",
        display_name: "Wavefront OBJ model",
        asset_class: AssetClass::Model,
        subtype: Some("obj"),
        supported_versions: &["wavefront-obj"],
        extensions: &["obj"],
        mime_types: &["model/obj", "text/plain"],
        parser_id: "shiori-obj",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "polygons are triangulated by fan and PNG map_Kd textures are supported",
            "missing MTL libraries and missing textures are soft warnings",
        ],
    },
    FormatDescriptor {
        format_id: "spine_skeleton",
        display_name: "Spine skeleton JSON + atlas package",
        asset_class: AssetClass::Model,
        subtype: Some("spine"),
        supported_versions: &["3.8", "4.x"],
        extensions: &["json"],
        mime_types: &["application/json"],
        parser_id: "shiori-spine-skeleton",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "the atlas description and page textures are hard package dependencies",
            "missing atlas regions are soft warnings",
            "preview composites atlas regions per skin; IK, constraints and mesh deform are not simulated",
        ],
    },
    FormatDescriptor {
        format_id: "live2d_model3",
        display_name: "Live2D Cubism 3/4 model3.json package",
        asset_class: AssetClass::Model,
        subtype: Some("live2d"),
        supported_versions: &["3", "4"],
        extensions: &["json"],
        mime_types: &["application/json"],
        parser_id: "shiori-live2d",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: true,
            preview: true,
            frames: false,
            locations: true,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "moc3 is validated by header magic/version/declared size/body hash only and is never decoded",
            "the moc3 file and texture pages are hard dependencies; expression/motion files are soft warnings",
            "preview renders a texture sheet with motion/expression labels; moc3 pose deformation is not applied",
        ],
    },
    FormatDescriptor {
        format_id: "spine_skel",
        display_name: "Spine binary skeleton (package recognition only)",
        asset_class: AssetClass::Model,
        subtype: Some("spine"),
        supported_versions: &[],
        extensions: &["skel"],
        mime_types: &["application/octet-stream"],
        parser_id: "shiori-spine-skel",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: false,
            preview: false,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "recognized as a Spine binary package and reports header information only",
            "dedicated Spine runtime decoding is not available; source bytes remain readable and exportable",
        ],
    },
    FormatDescriptor {
        format_id: "moc3",
        display_name: "Live2D moc3 data (package recognition only)",
        asset_class: AssetClass::Model,
        subtype: Some("live2d"),
        supported_versions: &[],
        extensions: &["moc3"],
        mime_types: &["application/octet-stream"],
        parser_id: "shiori-moc3",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: false,
            preview: false,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "recognized as a Live2D model package and reports header version/size only",
            "dedicated Live2D runtime decoding is not available; source bytes remain readable and exportable",
        ],
    },
    FormatDescriptor {
        format_id: "fbx",
        display_name: "FBX model (package recognition only)",
        asset_class: AssetClass::Model,
        subtype: Some("fbx"),
        supported_versions: &[],
        extensions: &["fbx"],
        mime_types: &["application/octet-stream"],
        parser_id: "shiori-fbx",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: false,
            preview: false,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "recognized as an FBX model package and reports header kind/version only",
            "dedicated FBX runtime decoding is not available; source bytes remain readable and exportable",
        ],
    },
    FormatDescriptor {
        format_id: "blend",
        display_name: "Blender .blend model (package recognition only)",
        asset_class: AssetClass::Model,
        subtype: Some("blend"),
        supported_versions: &[],
        extensions: &["blend"],
        mime_types: &["application/octet-stream"],
        parser_id: "shiori-blend",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: false,
            preview: false,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &[
            "recognized as a Blender package and reports header version only",
            "dedicated Blender runtime decoding is not available; source bytes remain readable and exportable",
        ],
    },
    FormatDescriptor {
        format_id: "opaque",
        display_name: "Unsupported / opaque format",
        asset_class: AssetClass::Opaque,
        subtype: Some("opaque"),
        supported_versions: &[],
        extensions: &[],
        mime_types: &["application/octet-stream"],
        parser_id: "shiori-opaque",
        parser_version: "1",
        capabilities: ContentFormatCapabilities {
            parse: false,
            preview: false,
            frames: false,
            locations: false,
            export_source: true,
        },
        tool_ids: &[],
        required_tools: &[],
        limitations: &["source bytes remain readable and exportable without content parsing"],
    },
];

pub fn format_descriptor(format_id: &str) -> Option<&'static FormatDescriptor> {
    ALL_FORMATS
        .iter()
        .find(|format| format.format_id == format_id)
}

pub(crate) fn asset_class_for_format_id(format_id: &str) -> Option<AssetClass> {
    format_descriptor(format_id).map(|descriptor| descriptor.asset_class)
}

/// Infers the asset class of a non-frame version from its primary file
/// identity without probing external tools. Used by historical-version
/// restore/export when the original content profile may have been cleared.
pub(crate) fn asset_class_for_file_ref(
    name: &str,
    relative_path: Option<&str>,
    mime: &str,
) -> AssetClass {
    let reference = relative_path.unwrap_or(name);
    let lower = reference.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    let extension = file_name
        .rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or("");
    match extension {
        "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "ogg" | "wav" | "mp3" | "flac" | "m4a"
        | "aac" => AssetClass::TimedMedia,
        "zip" => AssetClass::Bundle,
        "pdf" | "md" | "markdown" | "txt" | "text" | "log" | "html" | "htm" | "svg" | "csv"
        | "tsv" | "srt" | "vtt" | "ass" | "ssa" | "json" | "xml" | "yaml" | "yml" => {
            AssetClass::Document
        }
        "atlas" | "tres" | "meta" => AssetClass::FrameSequence,
        "gltf" | "glb" | "obj" | "skel" | "moc3" | "fbx" | "blend" => AssetClass::Model,
        "png" => AssetClass::StaticImage,
        _ => {
            if mime.starts_with("video/") || mime.starts_with("audio/") || mime == "application/ogg"
            {
                AssetClass::TimedMedia
            } else if mime == "application/zip" || mime == "application/x-zip-compressed" {
                AssetClass::Bundle
            } else if mime == "image/png" {
                AssetClass::StaticImage
            } else if mime == "application/pdf"
                || mime == "application/json"
                || mime == "application/xml"
                || mime == "image/svg+xml"
                || mime.starts_with("text/")
            {
                AssetClass::Document
            } else {
                AssetClass::Opaque
            }
        }
    }
}

pub fn format_registry(library_root: Option<&Path>) -> Vec<ContentFormatInfo> {
    let pdftotext = tools::probe_pdftotext();
    let unzip = tools::probe_unzip();
    let media_tools = tools::probe_media_tools(library_root);
    ALL_FORMATS
        .iter()
        .map(|format| {
            let tool_views: Vec<ContentToolView> = format
                .tool_ids
                .iter()
                .map(|tool_id| {
                    let required = format.required_tools.contains(tool_id);
                    match *tool_id {
                        "pdftotext" => pdftotext.view(required),
                        "unzip" => unzip.view(required),
                        "ffmpeg" => media_tools.ffmpeg.view(required),
                        "ffprobe" => media_tools.ffprobe.view(required),
                        other => ContentToolView {
                            id: other.to_string(),
                            required,
                            available: false,
                            version: None,
                        },
                    }
                })
                .collect();
            ContentFormatInfo {
                format_id: format.format_id.to_string(),
                display_name: format.display_name.to_string(),
                asset_class: format.asset_class,
                subtype: format.subtype.map(str::to_string),
                supported_versions: format
                    .supported_versions
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
                extensions: format
                    .extensions
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
                mime_types: format
                    .mime_types
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
                parser: ProcessorRef {
                    id: format.parser_id.to_string(),
                    version: format.parser_version.to_string(),
                },
                capabilities: format.capabilities.clone(),
                tools: tool_views,
                limitations: format
                    .limitations
                    .iter()
                    .map(|value| (*value).to_string())
                    .collect(),
                renderers: model::render::renderers_for_format(format),
            }
        })
        .collect()
}

pub fn asset_class_registry() -> Vec<ContentClassInfo> {
    vec![
        ContentClassInfo {
            class_id: "static_image".to_string(),
            label: "Static image".to_string(),
            supported: true,
            frame_based: true,
            description: "Single static PNG image rendered through previews.get.".to_string(),
            formats: vec!["png".to_string()],
        },
        ContentClassInfo {
            class_id: "frame_sequence".to_string(),
            label: "Frame sequence".to_string(),
            supported: true,
            frame_based: true,
            description: "PNG frame maps and atlas/engine packages rendered through previews.get."
                .to_string(),
            formats: vec![
                "png".to_string(),
                "aseprite_json".to_string(),
                "texture_packer_json".to_string(),
                "libgdx_atlas".to_string(),
                "spine_atlas".to_string(),
                "godot_tres".to_string(),
                "unity_meta".to_string(),
            ],
        },
        ContentClassInfo {
            class_id: "document".to_string(),
            label: "Document".to_string(),
            supported: true,
            frame_based: false,
            description: "Text, table, subtitle, HTML, SVG and PDF documents with locatable units."
                .to_string(),
            formats: vec![
                "plain_text".to_string(),
                "json_document".to_string(),
                "markdown".to_string(),
                "csv".to_string(),
                "tsv".to_string(),
                "srt".to_string(),
                "webvtt".to_string(),
                "ass".to_string(),
                "html".to_string(),
                "svg".to_string(),
                "pdf".to_string(),
            ],
        },
        ContentClassInfo {
            class_id: "timed_media".to_string(),
            label: "Timed media".to_string(),
            supported: true,
            frame_based: false,
            description: "Video and audio timed media with probed tracks and timed previews."
                .to_string(),
            formats: vec![
                "mp4".to_string(),
                "mov".to_string(),
                "webm".to_string(),
                "mkv".to_string(),
                "avi".to_string(),
                "ogg".to_string(),
                "wav".to_string(),
                "mp3".to_string(),
                "flac".to_string(),
                "m4a".to_string(),
                "aac".to_string(),
            ],
        },
        ContentClassInfo {
            class_id: "model".to_string(),
            label: "Model".to_string(),
            supported: true,
            frame_based: false,
            description: "3D, Spine and Live2D model packages with structural parsing and built-in preview rendering."
                .to_string(),
            formats: vec![
                "gltf_json".to_string(),
                "glb".to_string(),
                "obj".to_string(),
                "spine_skeleton".to_string(),
                "live2d_model3".to_string(),
                "spine_skel".to_string(),
                "moc3".to_string(),
                "fbx".to_string(),
                "blend".to_string(),
            ],
        },
        ContentClassInfo {
            class_id: "bundle".to_string(),
            label: "Bundle".to_string(),
            supported: true,
            frame_based: false,
            description: "Archive package whose entries are listed and text entries indexed."
                .to_string(),
            formats: vec!["zip".to_string()],
        },
        ContentClassInfo {
            class_id: "opaque".to_string(),
            label: "Opaque".to_string(),
            supported: true,
            frame_based: false,
            description: "Unknown formats kept readable and exportable with capability info."
                .to_string(),
            formats: vec!["opaque".to_string()],
        },
    ]
}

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

fn detect_format_id_by_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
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
        "json" => "application/json",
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
            }
            format_descriptor("json_document").unwrap_or_else(opaque_descriptor)
        }
        "atlas" => atlas::detect_atlas_format(primary, files),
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
    if primary.pixels.is_some() || primary.mime == "image/png" {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            "PNG images use the frame preview pipeline",
        )
        .with_detail("reason", "unsupported_mime")
        .with_detail("mime", "image/png"));
    }
    let descriptor = detect_format(primary, files);
    match descriptor.format_id {
        "aseprite_json" => atlas::parse_aseprite(primary, files),
        "texture_packer_json" => atlas::parse_texture_packer(primary, files),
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

// ---------------------------------------------------------------------------
// Storage and query helpers
// ---------------------------------------------------------------------------

use std::collections::HashMap;

use base64::Engine as _;
use shiori_api::{
    DEFAULT_CONTENT_TEXT_CHARS, DEFAULT_CONTENT_UNITS_LIMIT, LifecycleState,
    MAX_CONTENT_TEXT_CHARS, MAX_CONTENT_UNITS_LIMIT,
};

#[derive(Debug, Clone)]
pub(crate) struct StoredContentProfile {
    pub profile: ContentProfileView,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ContentUnitRow {
    pub unit_id: String,
    pub kind: String,
    pub order_index: u32,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: Option<String>,
    pub text_sha256: Option<String>,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub metadata: Value,
}

fn canonical_json_string(value: &Value) -> String {
    crate::store::canonical_json(value)
}

pub(crate) fn deterministic_unit_id(
    version_id: &str,
    order_index: u32,
    kind: &str,
    locator_json: &str,
) -> String {
    let digest = sha256_hex(format!("{version_id}|{order_index}|{kind}|{locator_json}"));
    format!("cu_{}", &digest[..24])
}

pub(crate) fn delete_content_for_asset_except(
    conn: &Connection,
    asset_id: &str,
    keep_version_id: &str,
) -> Result<u32, ApiError> {
    let removed = db::map_db(
        "content units cleanup",
        conn.execute(
            "DELETE FROM content_units WHERE asset_id = ?1 AND version_id != ?2",
            params![asset_id, keep_version_id],
        ),
    )?;
    db::map_db(
        "content profiles cleanup",
        conn.execute(
            "DELETE FROM content_profiles WHERE asset_id = ?1 AND version_id != ?2",
            params![asset_id, keep_version_id],
        ),
    )?;
    db::map_db(
        "timed frames cleanup",
        conn.execute(
            "DELETE FROM media_frames WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    db::map_db(
        "timed tracks cleanup",
        conn.execute(
            "DELETE FROM timed_tracks WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    db::map_db(
        "timed checkpoints cleanup",
        conn.execute(
            "DELETE FROM media_checkpoints WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    db::map_db(
        "media index state cleanup",
        conn.execute(
            "DELETE FROM media_index_state WHERE version_id IN (
                SELECT version_id FROM asset_versions
                WHERE asset_id = ?1 AND version_id != ?2
             )",
            params![asset_id, keep_version_id],
        ),
    )?;
    Ok(removed as u32)
}

pub(crate) fn insert_parsed_content_tx(
    conn: &Connection,
    version_id: &str,
    asset_id: &str,
    parsed: &ParsedContent,
    now_text: &str,
) -> Result<(), ApiError> {
    let statistics_json = canonical_json_string(&parsed.statistics);
    let warnings_json = serde_json::to_string(&parsed.warnings)
        .map_err(|error| db::internal_error("content warnings encode", error))?;
    let dependencies_json = serde_json::to_string(&parsed.dependencies)
        .map_err(|error| db::internal_error("content dependencies encode", error))?;
    let tools_json = serde_json::to_string(&parsed.tools)
        .map_err(|error| db::internal_error("content tools encode", error))?;
    let limitations_json = serde_json::to_string(&parsed.limitations)
        .map_err(|error| db::internal_error("content limitations encode", error))?;
    db::map_db(
        "content profile upsert",
        conn.execute(
            "INSERT INTO content_profiles(
                version_id, asset_id, format_id, format_version, subtype, parser_id,
                parser_version, parse_state, preview_state, statistics_json, warnings_json,
                dependencies_json, tools_json, limitations_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)
             ON CONFLICT(version_id) DO UPDATE SET
                asset_id = excluded.asset_id,
                format_id = excluded.format_id,
                format_version = excluded.format_version,
                subtype = excluded.subtype,
                parser_id = excluded.parser_id,
                parser_version = excluded.parser_version,
                parse_state = excluded.parse_state,
                preview_state = excluded.preview_state,
                statistics_json = excluded.statistics_json,
                warnings_json = excluded.warnings_json,
                dependencies_json = excluded.dependencies_json,
                tools_json = excluded.tools_json,
                limitations_json = excluded.limitations_json,
                updated_at = excluded.updated_at",
            params![
                version_id,
                asset_id,
                parsed.format_id,
                parsed.format_version,
                parsed.subtype,
                parsed.parser_id,
                parsed.parser_version,
                parsed.parse_state.as_str(),
                parsed.preview_state.as_str(),
                statistics_json,
                warnings_json,
                dependencies_json,
                tools_json,
                limitations_json,
                now_text,
            ],
        ),
    )?;
    db::map_db(
        "content units delete",
        conn.execute(
            "DELETE FROM content_units WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    for (order_index, parsed_unit) in parsed.units.iter().enumerate() {
        if order_index >= MAX_CONTENT_UNITS {
            break;
        }
        let locator_json = canonical_json_string(&parsed_unit.locator);
        let unit_id = deterministic_unit_id(
            version_id,
            order_index as u32,
            &parsed_unit.kind,
            &locator_json,
        );
        let metadata_json = canonical_json_string(&parsed_unit.metadata);
        let text_sha256 = parsed_unit
            .text
            .as_ref()
            .map(|text| sha256_hex(text.as_bytes()));
        db::map_db(
            "content unit insert",
            conn.execute(
                "INSERT INTO content_units(
                    unit_id, version_id, asset_id, file_role, ordinal, relative_path,
                    unit_kind, locator_json, text, text_sha256, order_index, metadata_json,
                    created_at, track_id, start_ms, end_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    unit_id,
                    version_id,
                    asset_id,
                    assets::role_as_str(parsed_unit.file_role),
                    parsed_unit.ordinal as i64,
                    parsed_unit.relative_path,
                    parsed_unit.kind,
                    locator_json,
                    parsed_unit.text,
                    text_sha256,
                    order_index as i64,
                    metadata_json,
                    now_text,
                    parsed_unit.track_id,
                    parsed_unit.start_ms.map(|value| value as i64),
                    parsed_unit.end_ms.map(|value| value as i64),
                ],
            ),
        )?;
    }
    crate::timed::insert_timed_derived_tx(
        conn,
        version_id,
        &parsed.tracks,
        &parsed.media_frames,
        now_text,
    )?;
    Ok(())
}

fn decode_terms_json<T: serde::de::DeserializeOwned>(
    context: &str,
    raw: &str,
    fallback: T,
) -> Result<T, ApiError> {
    if raw.trim().is_empty() {
        return Ok(fallback);
    }
    serde_json::from_str(raw).map_err(|error| db::internal_error(context, error))
}

pub(crate) fn load_profile_view(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<StoredContentProfile>, ApiError> {
    let row = db::map_db(
        "content profile query",
        conn.query_row(
            "SELECT format_id, format_version, subtype, parser_id, parser_version,
                    parse_state, preview_state, statistics_json, warnings_json,
                    dependencies_json, tools_json, limitations_json, created_at, updated_at
             FROM content_profiles WHERE version_id = ?1",
            params![version_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, String>(12)?,
                    row.get::<_, String>(13)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        format_id,
        format_version,
        subtype,
        parser_id,
        parser_version,
        parse_state,
        preview_state,
        statistics_json,
        warnings_json,
        dependencies_json,
        tools_json,
        limitations_json,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let parse_state = match parse_state.as_str() {
        "parsed" => ContentParseState::Parsed,
        "partial" => ContentParseState::Partial,
        "unsupported" => ContentParseState::Unsupported,
        "tool_missing" => ContentParseState::ToolMissing,
        _ => ContentParseState::Failed,
    };
    let preview_state = match preview_state.as_str() {
        "ready" => ContentPreviewState::Ready,
        "partial" => ContentPreviewState::Partial,
        "unsupported" => ContentPreviewState::Unsupported,
        "tool_missing" => ContentPreviewState::ToolMissing,
        _ => ContentPreviewState::Failed,
    };
    let statistics: Value =
        decode_terms_json("content statistics decode", &statistics_json, json!({}))?;
    let warnings: Vec<ContentWarning> =
        decode_terms_json("content warnings decode", &warnings_json, Vec::new())?;
    let dependencies: Vec<ContentDependency> = decode_terms_json(
        "content dependencies decode",
        &dependencies_json,
        Vec::new(),
    )?;
    let tools: Vec<ContentToolView> =
        decode_terms_json("content tools decode", &tools_json, Vec::new())?;
    let limitations: Vec<String> =
        decode_terms_json("content limitations decode", &limitations_json, Vec::new())?;
    Ok(Some(StoredContentProfile {
        profile: ContentProfileView {
            format_id,
            format_version,
            subtype,
            parser_id,
            parser_version,
            parse_state,
            preview_state,
            statistics,
            warnings,
            dependencies,
            tools,
            created_at,
            updated_at,
        },
        limitations,
    }))
}

pub(crate) fn load_units(
    conn: &Connection,
    version_id: &str,
    kind_filter: Option<&str>,
) -> Result<Vec<ContentUnitRow>, ApiError> {
    let mut statement = db::map_db(
        "content units prepare",
        conn.prepare(
            "SELECT unit_id, unit_kind, order_index, file_role, ordinal, relative_path,
                    locator_json, text, text_sha256, track_id, start_ms, end_ms, metadata_json
             FROM content_units WHERE version_id = ?1
             ORDER BY order_index ASC, unit_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, String>(12)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("content units query", rows)?;
    let mut units = Vec::with_capacity(rows.len());
    for (
        unit_id,
        kind,
        order_index,
        role_text,
        ordinal,
        relative_path,
        locator_json,
        text,
        text_sha256,
        track_id,
        start_ms,
        end_ms,
        metadata_json,
    ) in rows
    {
        if let Some(filter) = kind_filter
            && kind != filter
        {
            continue;
        }
        let Some(file_role) = assets::parse_role(&role_text) else {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "invalid content unit file role",
            ));
        };
        let locator: Value = decode_terms_json("content locator decode", &locator_json, json!({}))?;
        let metadata: Value =
            decode_terms_json("content metadata decode", &metadata_json, json!({}))?;
        units.push(ContentUnitRow {
            unit_id,
            kind,
            order_index: order_index.max(0) as u32,
            file_role,
            ordinal: ordinal.max(0) as u32,
            relative_path,
            locator,
            text,
            text_sha256,
            track_id,
            start_ms: start_ms.map(|value| value.max(0) as u64),
            end_ms: end_ms.map(|value| value.max(0) as u64),
            metadata,
        });
    }
    Ok(units)
}

fn unit_provider_matches(metadata: &Value, identity: Option<&(String, String, String)>) -> bool {
    let Some(identity) = identity else {
        return false;
    };
    metadata.get("provider_id").and_then(Value::as_str) == Some(identity.0.as_str())
        && metadata.get("model").and_then(Value::as_str) == Some(identity.1.as_str())
        && metadata.get("model_version").and_then(Value::as_str) == Some(identity.2.as_str())
}

/// Loads content units that are current for querying: transcript and OCR
/// frame units only remain visible while their provider identity is the
/// effective provider, so switching providers never exposes stale transcripts.
pub(crate) fn load_units_visible(
    conn: &Connection,
    version_id: &str,
    kind_filter: Option<&str>,
) -> Result<Vec<ContentUnitRow>, ApiError> {
    let units = load_units(conn, version_id, kind_filter)?;
    let transcription_identity =
        crate::analysis::effective_provider_view(conn, shiori_api::TaskKind::Transcription)?
            .identity;
    let ocr_identity =
        crate::analysis::effective_provider_view(conn, shiori_api::TaskKind::Ocr)?.identity;
    Ok(units
        .into_iter()
        .filter(|unit| match unit.kind.as_str() {
            "transcript_segment" => {
                unit_provider_matches(&unit.metadata, transcription_identity.as_ref())
            }
            "ocr_frame" => unit_provider_matches(&unit.metadata, ocr_identity.as_ref()),
            _ => true,
        })
        .collect())
}

pub(crate) fn load_unit_by_id(
    conn: &Connection,
    version_id: &str,
    unit_id: &str,
) -> Result<Option<ContentUnitRow>, ApiError> {
    let units = load_units_visible(conn, version_id, None)?;
    Ok(units.into_iter().find(|unit| unit.unit_id == unit_id))
}

/// One timed-media content unit pending storage.
#[derive(Debug, Clone)]
pub(crate) struct TimedUnitInput {
    pub kind: String,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: Option<String>,
    pub metadata: Value,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

/// Replaces matching timed content units (same kind and optional track and
/// locator key) while keeping every timed unit of the version deterministically
/// ordered and identified. Re-running a stage (or `force`) therefore produces
/// the same `unit_id`/`order_index` values instead of appending forever.
fn timed_unit_kind_order(kind: &str) -> u8 {
    match kind {
        "subtitle_cue" => 0,
        "transcript_segment" => 1,
        "ocr_frame" => 2,
        _ => 3,
    }
}

fn timed_unit_from_row(unit: ContentUnitRow) -> TimedUnitInput {
    TimedUnitInput {
        kind: unit.kind,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path,
        locator: unit.locator,
        text: unit.text,
        metadata: unit.metadata,
        track_id: unit.track_id,
        start_ms: unit.start_ms,
        end_ms: unit.end_ms,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_timed_units_tx(
    conn: &Connection,
    version_id: &str,
    asset_id: &str,
    kind: &str,
    match_track: Option<&str>,
    match_locator: Option<(&str, &Value)>,
    units: &[TimedUnitInput],
    now_text: &str,
) -> Result<(), ApiError> {
    let existing = load_units(conn, version_id, None)?;
    let managed_kind = |candidate: &str| {
        matches!(
            candidate,
            "subtitle_cue" | "transcript_segment" | "ocr_frame"
        ) || candidate == kind
    };
    let mut combined: Vec<TimedUnitInput> = Vec::new();
    let mut managed_ids: Vec<String> = Vec::new();
    let mut non_managed_orders: Vec<u32> = Vec::new();
    let mut replaced_any = false;
    for unit in existing {
        if !managed_kind(&unit.kind) {
            non_managed_orders.push(unit.order_index);
            continue;
        }
        managed_ids.push(unit.unit_id.clone());
        let same_kind = unit.kind == kind;
        let same_track = match_track.is_none_or(|track| unit.track_id.as_deref() == Some(track));
        let same_locator = match_locator.is_none_or(|(key, value)| {
            unit.locator.get(key).map(crate::store::canonical_json)
                == Some(crate::store::canonical_json(value))
        });
        if same_kind && same_track && same_locator {
            replaced_any = true;
            continue;
        }
        combined.push(timed_unit_from_row(unit));
    }
    let replacing_count = units.len();
    combined.extend(units.iter().cloned());
    // Deterministic global order: fixed kind groups, then track, timeline and
    // locator. Identical reruns sort identically, so ids stay stable.
    let mut keyed: Vec<(u8, String, u64, u64, String, TimedUnitInput)> = combined
        .into_iter()
        .map(|unit| {
            let locator_json = canonical_json_string(&unit.locator);
            (
                timed_unit_kind_order(&unit.kind),
                unit.track_id.clone().unwrap_or_default(),
                unit.start_ms.unwrap_or(u64::MAX),
                unit.end_ms.unwrap_or(u64::MAX),
                locator_json,
                unit,
            )
        })
        .collect();
    keyed.sort_by(|left, right| {
        (
            left.0,
            &left.1,
            left.2,
            left.3,
            &left.4,
            left.5.ordinal,
            left.5.relative_path.as_deref(),
        )
            .cmp(&(
                right.0,
                &right.1,
                right.2,
                right.3,
                &right.4,
                right.5.ordinal,
                right.5.relative_path.as_deref(),
            ))
    });
    for unit_id in &managed_ids {
        db::map_db(
            "timed content unit delete",
            conn.execute(
                "DELETE FROM content_units WHERE version_id = ?1 AND unit_id = ?2",
                params![version_id, unit_id],
            ),
        )?;
    }
    let base_order = non_managed_orders
        .into_iter()
        .max()
        .map(|value| value.saturating_add(1))
        .unwrap_or(0);
    let available = (MAX_CONTENT_UNITS as u32).saturating_sub(base_order) as usize;
    let mut order_index = base_order;
    for (_, _, _, _, locator_json, parsed_unit) in keyed.into_iter().take(available) {
        let unit_id =
            deterministic_unit_id(version_id, order_index, &parsed_unit.kind, &locator_json);
        let metadata_json = canonical_json_string(&parsed_unit.metadata);
        let text_sha256 = parsed_unit
            .text
            .as_ref()
            .map(|text| sha256_hex(text.as_bytes()));
        db::map_db(
            "timed content unit insert",
            conn.execute(
                "INSERT OR REPLACE INTO content_units(
                    unit_id, version_id, asset_id, file_role, ordinal, relative_path,
                    unit_kind, locator_json, text, text_sha256, order_index, metadata_json,
                    created_at, track_id, start_ms, end_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    unit_id,
                    version_id,
                    asset_id,
                    assets::role_as_str(parsed_unit.file_role),
                    parsed_unit.ordinal as i64,
                    parsed_unit.relative_path,
                    parsed_unit.kind,
                    locator_json,
                    parsed_unit.text,
                    text_sha256,
                    order_index as i64,
                    metadata_json,
                    now_text,
                    parsed_unit.track_id,
                    parsed_unit.start_ms.map(|value| value as i64),
                    parsed_unit.end_ms.map(|value| value as i64),
                ],
            ),
        )?;
        order_index = order_index.saturating_add(1);
    }
    if replacing_count > 0 || replaced_any || !managed_ids.is_empty() {
        store::set_setting(conn, "search_documents_reconcile", "true")?;
    }
    Ok(())
}

pub(crate) fn profile_capability_from_stored(
    stored: &StoredContentProfile,
) -> ContentCapabilityView {
    let profile = &stored.profile;
    let descriptor = format_descriptor(&profile.format_id);
    let supported =
        profile.parse_state != ContentParseState::Unsupported || profile.format_id != "opaque";
    let (supported_versions, preview_via, descriptor_limits, tools_caps) = match descriptor {
        Some(desc) => (
            desc.supported_versions
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
            if desc.capabilities.frames {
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
            },
            desc.limitations
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
            desc.tool_ids,
        ),
        None => (Vec::new(), None, Vec::new(), &[][..]),
    };
    let mut limitations = descriptor_limits;
    for limit in &stored.limitations {
        if !limitations.contains(limit) {
            limitations.push(limit.clone());
        }
    }
    let mut tools = profile.tools.clone();
    for tool_id in tools_caps {
        if !tools.iter().any(|tool| tool.id == *tool_id) {
            tools.push(ContentToolView {
                id: (*tool_id).to_string(),
                required: true,
                available: false,
                version: None,
            });
        }
    }
    let message = match profile.parse_state {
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
        asset_class: descriptor
            .map(|desc| desc.asset_class)
            .unwrap_or(AssetClass::Opaque),
        format_id: profile.format_id.clone(),
        format_version: profile.format_version.clone(),
        subtype: profile.subtype.clone(),
        parse_state: profile.parse_state,
        preview_state: profile.preview_state,
        supported_versions,
        limitations,
        tools,
        preview_via,
        message,
    }
}

fn synthesize_png_profile(version: &VersionRow, asset_class: AssetClass) -> StoredContentProfile {
    let mode = version.frame_map.mode;
    let mode_name = match mode {
        FrameStructureMode::Single => "single",
        FrameStructureMode::Grid => "grid",
        FrameStructureMode::Explicit => "explicit",
        FrameStructureMode::Files => "files",
        FrameStructureMode::None => "none",
    };
    StoredContentProfile {
        profile: ContentProfileView {
            format_id: "png".to_string(),
            format_version: Some("1.0".to_string()),
            subtype: Some(mode_name.to_string()),
            parser_id: "shiori-png-frames".to_string(),
            parser_version: "1".to_string(),
            parse_state: ContentParseState::Parsed,
            preview_state: ContentPreviewState::Ready,
            statistics: json!({
                "frame_structure_mode": mode_name,
                "slot_count": version.summary.slot_count,
                "sequence_count": version.sequences.len(),
            }),
            warnings: Vec::new(),
            dependencies: Vec::new(),
            tools: Vec::new(),
            created_at: version.created_at.clone(),
            updated_at: version.created_at.clone(),
        },
        limitations: vec![format!(
            "PNG {} assets are rendered through previews.get; content units are not generated",
            assets::asset_class_as_str(asset_class)
        )],
    }
}

fn png_capability(
    profile: &StoredContentProfile,
    asset_class: AssetClass,
) -> ContentCapabilityView {
    ContentCapabilityView {
        supported: true,
        asset_class,
        format_id: profile.profile.format_id.clone(),
        format_version: profile.profile.format_version.clone(),
        subtype: profile.profile.subtype.clone(),
        parse_state: profile.profile.parse_state,
        preview_state: profile.profile.preview_state,
        supported_versions: vec!["1.0".to_string()],
        limitations: profile.limitations.clone(),
        tools: Vec::new(),
        preview_via: Some("previews.get".to_string()),
        message: "frame asset; use previews.get for rendered frame previews".to_string(),
    }
}

/// Loads the immutable version package bytes for lazy re-derivation.
pub(crate) fn package_files_for_version(
    state: &CoreState,
    version: &VersionRow,
) -> Result<Vec<PackageFile>, ApiError> {
    let count = version.file_refs.len();
    let primary_index = version
        .file_refs
        .iter()
        .position(|file_ref| file_ref.role == FileRole::Primary);
    let mut order: Vec<usize> = (0..count).collect();
    if let Some(primary) = primary_index {
        order.retain(|index| *index != primary);
        order.insert(0, primary);
    }
    let mut slots: Vec<Option<PackageFile>> = (0..count).map(|_| None).collect();
    let mut model_package = false;
    let mut texture_budget = model::TextureBudget::new();
    for index in order {
        let file_ref = &version.file_refs[index];
        let path = crate::blob::blob_path(state.library.root(), &file_ref.blob_sha256);
        let bytes = std::fs::read(&path).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to read content blob: {error}"),
            )
        })?;
        if bytes.len() as u64 > crate::media::MAX_SOURCE_BYTES {
            return Err(limit_error(
                "source_bytes",
                "source file exceeds the 64 MiB limit",
                crate::media::MAX_SOURCE_BYTES,
            ));
        }
        let actual_sha = sha256_hex(&bytes);
        let relative_path = file_ref
            .relative_path
            .clone()
            .unwrap_or_else(|| file_ref.name.clone());
        let mime = if file_ref.mime.is_empty() {
            mime_for_path_and_bytes(&file_ref.name, &bytes)
        } else {
            file_ref.mime.clone()
        };
        if Some(index) == primary_index {
            model_package = model::primary_indicates_model_package(&relative_path, &mime, &bytes);
        }
        let technical_facts = file_ref
            .technical_facts
            .clone()
            .unwrap_or_else(|| neutral_facts(mime.clone(), bytes.len() as u64, actual_sha.clone()));
        let pixels = if mime == "image/png" {
            if model_package {
                texture_budget.reserve_png_bytes(&bytes)?;
            }
            Some(crate::media::decode_png_bytes(&bytes).map_err(|_| {
                ApiError::new(ErrorCode::InvalidRequest, "image file is not a valid PNG")
                    .with_detail("reason", "invalid_png")
                    .with_detail("file_role", assets::role_as_str(file_ref.role))
                    .with_detail("file_ordinal", file_ref.ordinal)
            })?)
        } else {
            None
        };
        slots[index] = Some(PackageFile {
            role: file_ref.role,
            ordinal: file_ref.ordinal,
            relative_path,
            name: file_ref.name.clone(),
            mime,
            bytes,
            sha256: actual_sha,
            size_bytes: file_ref.size_bytes,
            technical_facts,
            pixels,
        });
    }
    Ok(slots.into_iter().flatten().collect())
}

/// Technical facts for non-raster files: neutral zero geometry, real MIME,
/// size and hash.
pub fn neutral_facts(mime: String, size_bytes: u64, sha256: String) -> TechnicalFacts {
    TechnicalFacts {
        mime,
        size_bytes,
        sha256,
        source_width: 0,
        source_height: 0,
        has_alpha_channel: false,
        total_pixel_count: 0,
        transparent_pixel_count: 0,
        is_fully_opaque: false,
    }
}

pub(crate) fn resolve_content_target(
    state: &CoreState,
    auth: &AuthContext,
    asset_id: &str,
    version_id: Option<&str>,
) -> Result<(assets::AssetRow, VersionRow), ApiError> {
    let conn = state.db.lock();
    let Some(asset) = assets::load_asset(&conn, asset_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let scope = crate::access::AccessScope::load(&conn, auth)?;
    if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let version_id = match version_id {
        Some(id) => id.to_string(),
        None => asset
            .current_version_id
            .clone()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
    };
    let Some(version) = assets::load_version(&conn, &version_id)? else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    if version.asset_id != asset.asset_id {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    if !version
        .file_refs
        .iter()
        .any(|file_ref| file_ref.role == FileRole::Primary)
    {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    Ok((asset, version))
}

fn current_tool_views(
    library_root: Option<&Path>,
    descriptor: &FormatDescriptor,
) -> Vec<ContentToolView> {
    if descriptor.tool_ids.is_empty() {
        return Vec::new();
    }
    let mut media: Option<tools::MediaTools> = None;
    let mut pdftotext: Option<tools::ToolProbe> = None;
    let mut unzip: Option<tools::ToolProbe> = None;
    for tool_id in descriptor.tool_ids {
        match *tool_id {
            "ffmpeg" | "ffprobe" => {
                let _ = media.get_or_insert_with(|| tools::probe_media_tools(library_root));
            }
            "pdftotext" => {
                let _ = pdftotext.get_or_insert_with(tools::probe_pdftotext);
            }
            "unzip" => {
                let _ = unzip.get_or_insert_with(tools::probe_unzip);
            }
            _ => {}
        }
    }
    descriptor
        .tool_ids
        .iter()
        .map(|tool_id| {
            let required = descriptor.required_tools.contains(tool_id);
            match *tool_id {
                "ffmpeg" => media
                    .as_ref()
                    .map(|tools| tools.ffmpeg.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "ffprobe" => media
                    .as_ref()
                    .map(|tools| tools.ffprobe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "pdftotext" => pdftotext
                    .as_ref()
                    .map(|probe| probe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                "unzip" => unzip
                    .as_ref()
                    .map(|probe| probe.view(required))
                    .unwrap_or_else(|| unavailable_tool_view(tool_id, required)),
                other => unavailable_tool_view(other, required),
            }
        })
        .collect()
}

fn unavailable_tool_view(id: &str, required: bool) -> ContentToolView {
    ContentToolView {
        id: id.to_string(),
        required,
        available: false,
        version: None,
    }
}

fn profile_needs_reparse(library_root: Option<&Path>, stored: &StoredContentProfile) -> bool {
    let Some(descriptor) = format_descriptor(&stored.profile.format_id) else {
        return false;
    };
    if descriptor.tool_ids.is_empty() {
        return false;
    }
    if matches!(
        stored.profile.parse_state,
        ContentParseState::Parsed | ContentParseState::Partial
    ) && descriptor.required_tools.iter().any(|required| {
        !stored
            .profile
            .tools
            .iter()
            .any(|tool| tool.id == *required && tool.available)
    }) {
        return true;
    }
    let current = current_tool_views(library_root, descriptor);
    for tool in current {
        match stored.profile.tools.iter().find(|item| item.id == tool.id) {
            Some(stored_tool) => {
                if stored_tool.available != tool.available || stored_tool.version != tool.version {
                    return true;
                }
            }
            None => return true,
        }
    }
    false
}

pub(crate) fn ensure_profile(
    state: &CoreState,
    asset: &assets::AssetRow,
    version: &VersionRow,
) -> Result<(StoredContentProfile, bool), ApiError> {
    let existing = {
        let conn = state.db.lock();
        load_profile_view(&conn, &version.version_id)?
    };
    if let Some(profile) = existing
        && !profile_needs_reparse(Some(state.library.root()), &profile)
    {
        return Ok((profile, false));
    }
    let primary_ref = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if primary_ref.mime == "image/png" {
        return Ok((synthesize_png_profile(version, asset.asset_class), true));
    }
    // Derived content is cleared by backup restore; re-derive it lazily from
    // the authoritative immutable version package outside any database lock.
    let files = package_files_for_version(state, version)?;
    let Some(primary) = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .cloned()
    else {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    };
    let temp_dir = state.library.root().join("tmp").join("content");
    let parsed = parse_package(&primary, &files, &temp_dir)?;
    let now_text = now_rfc3339();
    {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        insert_parsed_content_tx(
            &tx,
            &version.version_id,
            &asset.asset_id,
            &parsed,
            &now_text,
        )?;
        db::map_db("transaction commit", tx.commit())?;
    }
    let conn = state.db.lock();
    let stored = load_profile_view(&conn, &version.version_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "content profile reload failed"))?;
    Ok((stored, false))
}

// ---------------------------------------------------------------------------
// Public query methods
// ---------------------------------------------------------------------------

pub(crate) fn formats(
    state: &CoreState,
    _auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        params::check_known_keys(values, &[], "content.formats params")?;
        let _: shiori_api::EmptyParams = params::deserialize(values)?;
        let result = ContentFormatsResult {
            formats: format_registry(Some(state.library.root())),
            asset_classes: asset_class_registry(),
        };
        serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

pub(crate) fn inspect(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (inspect_inner(state, auth, values), false)
}

fn model_summary_for_stored(
    stored: &StoredContentProfile,
) -> Option<shiori_api::ContentModelSummary> {
    let descriptor = format_descriptor(&stored.profile.format_id)?;
    if descriptor.asset_class != AssetClass::Model {
        return None;
    }
    Some(model::render::model_summary_from_profile(
        &stored.profile.format_id,
        stored.profile.format_version.clone(),
        &stored.profile.statistics,
        stored.profile.dependencies.clone(),
        stored.profile.parse_state,
    ))
}

pub(crate) fn capability_for_stored(stored: &StoredContentProfile) -> ContentCapabilityView {
    let mut capability = profile_capability_from_stored(stored);
    if let Some(summary) = model_summary_for_stored(stored) {
        let mut profile = stored.profile.clone();
        apply_model_capability(&mut capability, &mut profile, &summary);
    }
    capability
}

fn derived_paused_conflict() -> ApiError {
    ApiError::new(ErrorCode::Conflict, "derived processing is paused")
        .with_detail("reason", "derived_paused")
}

fn ensure_derived_not_paused(state: &CoreState) -> Result<(), ApiError> {
    let conn = state.db.lock();
    if crate::derived::derived_paused_conn(&conn)? {
        return Err(derived_paused_conflict());
    }
    Ok(())
}

fn effective_model_preview_state(
    summary: &shiori_api::ContentModelSummary,
    original: ContentPreviewState,
) -> ContentPreviewState {
    if summary.render_state.reason.as_deref() == Some("unsupported_format") {
        if summary.render_state.fallback.is_some() && original != ContentPreviewState::Failed {
            return ContentPreviewState::Partial;
        }
        return ContentPreviewState::Unsupported;
    }
    if summary.render_state.state == "failed" {
        return ContentPreviewState::Failed;
    }
    match summary.render_state.state.as_str() {
        "ready" => original,
        "partial" => {
            if original == ContentPreviewState::Ready {
                ContentPreviewState::Partial
            } else {
                original
            }
        }
        "unsupported" | "failed" => {
            if summary.render_state.fallback.is_some() {
                ContentPreviewState::Partial
            } else {
                ContentPreviewState::Unsupported
            }
        }
        _ => original,
    }
}

fn apply_model_capability(
    capability: &mut shiori_api::ContentCapabilityView,
    profile: &mut shiori_api::ContentProfileView,
    summary: &shiori_api::ContentModelSummary,
) {
    let effective = effective_model_preview_state(summary, capability.preview_state);
    capability.preview_state = effective;
    profile.preview_state = effective;
    if let Some(reason) = &summary.render_state.reason {
        let limitation = match reason.as_str() {
            "renderer_disabled" => Some("model_renderer_disabled"),
            "no_renderable_geometry" => Some("model_no_renderable_geometry"),
            "unsupported_format" => Some("binary_model_runtime_missing"),
            "partial_content" => Some("model_preview_partial"),
            _ => None,
        };
        if let Some(limitation) = limitation
            && !capability.limitations.iter().any(|item| item == limitation)
        {
            capability.limitations.push(limitation.to_string());
        }
    }
    if let Some(fallback) = &summary.render_state.fallback
        && !capability
            .limitations
            .iter()
            .any(|item| item == "texture_thumb_fallback_available")
    {
        let _ = fallback;
        capability
            .limitations
            .push("texture_thumb_fallback_available".to_string());
    }
}

fn inspect_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentInspectParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(params::invalid_params("asset_id must not be empty")
            .with_detail("field", "asset_id")
            .with_detail("reason", "invalid_value"));
    }
    let include_units = parsed.include_units.unwrap_or(false);
    let limit = parsed.units_limit.unwrap_or(DEFAULT_CONTENT_UNITS_LIMIT);
    if !(1..=MAX_CONTENT_UNITS_LIMIT).contains(&limit) {
        return Err(params::invalid_params("units_limit is out of range")
            .with_detail("field", "units_limit")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", MAX_CONTENT_UNITS_LIMIT));
    }
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (mut stored, synthesized_png) = ensure_profile(state, &asset, &version)?;
    let mut capability = if synthesized_png && stored.profile.format_id == "png" {
        png_capability(&stored, asset.asset_class)
    } else {
        profile_capability_from_stored(&stored)
    };
    let model_summary = model_summary_for_stored(&stored);
    if let Some(summary) = &model_summary {
        apply_model_capability(&mut capability, &mut stored.profile, summary);
    }
    let units = if stored.profile.format_id == "png" {
        Vec::new()
    } else {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, None)?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
    let mut text_units = 0u32;
    for unit in &units {
        *kinds.entry(unit.kind.clone()).or_insert(0) += 1;
        if unit.text.as_deref().is_some_and(|text| !text.is_empty()) {
            text_units += 1;
        }
    }
    let summary = ContentUnitsSummary {
        total: units.len() as u32,
        text_units,
        kinds,
    };
    let units_page = if include_units {
        let page = build_units_page(
            state.library_id(),
            &asset.asset_id,
            &version.version_id,
            &units,
            limit,
            parsed.units_cursor.as_deref(),
            None,
        )?;
        Some(page)
    } else {
        None
    };
    let (tracks, timed_index) = if crate::content::format_descriptor(&stored.profile.format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::TimedMedia)
    {
        let conn = state.db.lock();
        let tracks = crate::timed::load_timed_tracks(&conn, &version.version_id)?;
        let index = crate::media_index::load_media_index_state(&conn, &version.version_id)?;
        (tracks, index)
    } else {
        (Vec::new(), None)
    };
    let result = ContentInspectResult {
        asset_id: asset.asset_id,
        version_id: version.version_id,
        capability,
        profile: stored.profile,
        units_summary: summary,
        units: units_page,
        tracks,
        timed_index,
        model: model_summary,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn units(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (units_inner(state, auth, values), false)
}

fn units_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentUnitsParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(params::invalid_params("asset_id must not be empty")
            .with_detail("field", "asset_id")
            .with_detail("reason", "invalid_value"));
    }
    let limit = parsed.limit.unwrap_or(DEFAULT_CONTENT_UNITS_LIMIT);
    if !(1..=MAX_CONTENT_UNITS_LIMIT).contains(&limit) {
        return Err(params::invalid_params("limit is out of range")
            .with_detail("field", "limit")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", MAX_CONTENT_UNITS_LIMIT));
    }
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (stored, _) = ensure_profile(state, &asset, &version)?;
    let units = if stored.profile.format_id == "png" {
        Vec::new()
    } else {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, parsed.kind.as_deref())?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    let page = build_units_page(
        state.library_id(),
        &asset.asset_id,
        &version.version_id,
        &units,
        limit,
        parsed.cursor.as_deref(),
        parsed.kind.as_deref(),
    )?;
    serde_json::to_value(&page).map_err(|error| db::internal_error("result encode", error))
}

fn unit_view(unit: &ContentUnitRow) -> ContentUnitView {
    let (text_length, text_preview) = match &unit.text {
        Some(text) => (
            text.chars().count() as u32,
            Some(text.chars().take(256).collect::<String>()),
        ),
        None => (0, None),
    };
    ContentUnitView {
        unit_id: unit.unit_id.clone(),
        kind: unit.kind.clone(),
        order_index: unit.order_index,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path.clone(),
        locator: unit.locator.clone(),
        text_preview,
        text_length,
        text_sha256: unit.text_sha256.clone(),
        track_id: unit.track_id.clone(),
        start_ms: unit.start_ms,
        end_ms: unit.end_ms,
    }
}

fn encode_units_cursor(
    library_id: &str,
    version_id: &str,
    kind: Option<&str>,
    limit: u32,
    last: &ContentUnitRow,
) -> String {
    let payload = json!({
        "v": 1,
        "lib": library_id,
        "ver": version_id,
        "kind": kind,
        "limit": limit,
        "order": last.order_index,
        "unit": last.unit_id,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn decode_units_cursor(
    cursor: &str,
    library_id: &str,
    version_id: &str,
    kind: Option<&str>,
    limit: u32,
) -> Result<(u32, String), ApiError> {
    let invalid = || {
        params::invalid_params("invalid content units cursor")
            .with_detail("field", "cursor")
            .with_detail("reason", "invalid_cursor")
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| invalid())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if value.get("v").and_then(Value::as_u64) != Some(1)
        || value.get("lib").and_then(Value::as_str) != Some(library_id)
        || value.get("ver").and_then(Value::as_str) != Some(version_id)
        || value.get("kind").and_then(Value::as_str) != kind
        || value.get("limit").and_then(Value::as_u64) != Some(limit as u64)
    {
        return Err(invalid());
    }
    let order = value
        .get("order")
        .and_then(Value::as_u64)
        .ok_or_else(invalid)? as u32;
    let unit = value
        .get("unit")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?
        .to_string();
    Ok((order, unit))
}

fn build_units_page(
    library_id: &str,
    asset_id: &str,
    version_id: &str,
    units: &[ContentUnitRow],
    limit: u32,
    cursor: Option<&str>,
    kind: Option<&str>,
) -> Result<ContentUnitsPage, ApiError> {
    let total = units.len() as u32;
    let after = match cursor {
        Some(cursor) => Some(decode_units_cursor(
            cursor, library_id, version_id, kind, limit,
        )?),
        None => None,
    };
    let filtered: Vec<&ContentUnitRow> = units
        .iter()
        .filter(|unit| match &after {
            Some((order, unit_id)) => {
                (unit.order_index, unit.unit_id.as_str()) > (*order, unit_id.as_str())
            }
            None => true,
        })
        .collect();
    let take = limit as usize;
    let page_items: Vec<ContentUnitView> = filtered
        .iter()
        .take(take)
        .map(|unit| unit_view(unit))
        .collect();
    let has_more = filtered.len() > take;
    let next_cursor = if has_more {
        filtered
            .get(take - 1)
            .map(|unit| encode_units_cursor(library_id, version_id, kind, limit, unit))
    } else {
        None
    };
    Ok(ContentUnitsPage {
        asset_id: asset_id.to_string(),
        version_id: version_id.to_string(),
        items: page_items,
        total,
        has_more,
        next_cursor,
    })
}

pub(crate) fn read_unit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (read_unit_inner(state, auth, values), false)
}

fn read_unit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> Result<Value, ApiError> {
    let parsed: ContentReadUnitParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() || parsed.unit_id.is_empty() {
        return Err(
            params::invalid_params("asset_id and unit_id must not be empty")
                .with_detail("field", "unit_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let max_chars = parsed.max_chars.unwrap_or(DEFAULT_CONTENT_TEXT_CHARS);
    if !(1..=MAX_CONTENT_TEXT_CHARS).contains(&max_chars) {
        return Err(params::invalid_params("max_chars is out of range")
            .with_detail("field", "max_chars")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", MAX_CONTENT_TEXT_CHARS));
    }
    let offset = parsed.offset.unwrap_or(0);
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (_stored, _) = ensure_profile(state, &asset, &version)?;
    let unit = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_unit_by_id(&conn, &version.version_id, &parsed.unit_id)?
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
    }
    .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let text = unit.text.clone().unwrap_or_default();
    let total_chars = text.chars().count() as u32;
    if offset > total_chars {
        return Err(params::invalid_params("offset exceeds unit text length")
            .with_detail("field", "offset")
            .with_detail("reason", "out_of_range")
            .with_detail("total_chars", total_chars));
    }
    let slice: String = text
        .chars()
        .skip(offset as usize)
        .take(max_chars as usize)
        .collect();
    let chars_returned = slice.chars().count() as u32;
    let truncated = offset + chars_returned < total_chars;
    let result = ContentReadUnitResult {
        asset_id: asset.asset_id,
        version_id: version.version_id,
        unit_id: unit.unit_id,
        kind: unit.kind,
        locator: unit.locator,
        file_role: unit.file_role,
        ordinal: unit.ordinal,
        relative_path: unit.relative_path,
        offset,
        chars_returned,
        total_chars,
        truncated,
        text: slice,
        text_sha256: unit.text_sha256,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn preview(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    (preview_inner(state, auth, values), false)
}

fn preview_inner(state: &CoreState, auth: &AuthContext, values: &Value) -> Result<Value, ApiError> {
    let parsed: ContentPreviewParams = params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(params::invalid_params("asset_id must not be empty")
            .with_detail("field", "asset_id")
            .with_detail("reason", "invalid_value"));
    }
    let max_chars = parsed.max_chars.unwrap_or(DEFAULT_CONTENT_TEXT_CHARS);
    if !(1..=MAX_CONTENT_TEXT_CHARS).contains(&max_chars) {
        return Err(params::invalid_params("max_chars is out of range")
            .with_detail("field", "max_chars")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", MAX_CONTENT_TEXT_CHARS));
    }
    let limit = parsed.limit.unwrap_or(50);
    if limit == 0 || limit > MAX_CONTENT_UNITS_LIMIT {
        return Err(params::invalid_params("limit is out of range")
            .with_detail("field", "limit")
            .with_detail("reason", "out_of_range")
            .with_detail("min", 1)
            .with_detail("max", MAX_CONTENT_UNITS_LIMIT));
    }
    let (asset, version) =
        resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
    let (stored, synthesized_png) = ensure_profile(state, &asset, &version)?;
    let capability = if synthesized_png && stored.profile.format_id == "png" {
        png_capability(&stored, asset.asset_class)
    } else {
        profile_capability_from_stored(&stored)
    };
    let profile = &stored.profile;
    let format_id = profile.format_id.clone();
    let subtype = profile.subtype.clone();
    let parse_state = profile.parse_state;
    let preview_state = profile.preview_state;
    let warnings = profile.warnings.clone();
    let title = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if scope.can_read_field(&asset.asset_id, &asset.placement_path, "title") {
            asset.metadata.title.clone()
        } else {
            None
        }
    };
    if format_descriptor(&format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::Model)
    {
        if let Some(kind) = parsed.kind
            && kind != ContentPreviewKind::Model
        {
            return Err(
                params::invalid_params("model assets only support kind=model")
                    .with_detail("field", "kind")
                    .with_detail("reason", "unsupported_preview_kind"),
            );
        }
        ensure_derived_not_paused(state)?;
        let selector = parsed.selector.clone().unwrap_or_default();
        let mut stored_for_model = stored.clone();
        let summary_base = model_summary_for_stored(&stored_for_model)
            .ok_or_else(|| db::internal_error("model preview", "model summary missing"))?;
        let mut capability = capability.clone();
        apply_model_capability(
            &mut capability,
            &mut stored_for_model.profile,
            &summary_base,
        );
        let (mut summary, mut previews) = (summary_base.clone(), Vec::new());
        let mut result_warnings = warnings.clone();
        match model::render::build_model_preview(
            state,
            &asset.asset_id,
            &version,
            &selector,
            None,
            Some(&format_id),
        ) {
            Ok((manifest, bytes)) => {
                model::render::write_model_preview_cache(state, &manifest, &bytes)?;
                let normalized_selector = manifest
                    .model
                    .as_ref()
                    .map(|meta| serde_json::to_value(&meta.selector).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null);
                let fallback = manifest
                    .model
                    .as_ref()
                    .and_then(|meta| meta.fallback.clone());
                if let Some(meta) = &manifest.model
                    && !meta.warnings.is_empty()
                {
                    result_warnings = meta.warnings.clone();
                }
                previews_out_push(
                    &mut previews,
                    manifest.preview_id.clone(),
                    manifest.kind,
                    normalized_selector,
                    manifest.processor.clone(),
                    fallback,
                );
            }
            Err(error) => {
                let explicit_reason = error
                    .details
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let degraded = match error.code {
                    ErrorCode::InvalidRequest => {
                        explicit_reason.as_deref() == Some("render_failed")
                    }
                    ErrorCode::UnsupportedType => true,
                    _ => false,
                };
                if !degraded {
                    return Err(error);
                }
                let reason = explicit_reason.unwrap_or_else(|| "renderer_unavailable".to_string());
                let state_name = if error.code == ErrorCode::InvalidRequest {
                    "failed"
                } else {
                    "unsupported"
                };
                summary.renderable = false;
                let fallback = summary.render_state.fallback.clone();
                summary.render_state = shiori_api::ModelRenderState {
                    available: false,
                    state: state_name.to_string(),
                    renderer: summary.render_state.renderer.clone(),
                    reason: Some(reason),
                    fallback,
                };
            }
        }
        apply_model_capability(&mut capability, &mut stored_for_model.profile, &summary);
        let result = ContentPreviewResult {
            asset_id: asset.asset_id.clone(),
            version_id: version.version_id.clone(),
            format_id: format_id.clone(),
            subtype: subtype.clone(),
            parse_state,
            preview_state: capability.preview_state,
            kind: ContentPreviewKind::Model,
            title: title.clone(),
            text: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            cues: Vec::new(),
            entries: Vec::new(),
            timed: None,
            model: Some(shiori_api::ContentModelPreview { summary, previews }),
            truncated: false,
            warnings: result_warnings,
            capability,
        };
        return serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error));
    }
    if parsed.selector.is_some() {
        return Err(
            params::invalid_params("selector is only applicable to model assets")
                .with_detail("field", "selector")
                .with_detail("reason", "selector_not_supported"),
        );
    }
    let frame_format = format_id == "png"
        || matches!(
            format_id.as_str(),
            "aseprite_json"
                | "texture_packer_json"
                | "libgdx_atlas"
                | "spine_atlas"
                | "godot_tres"
                | "unity_meta"
        );
    let unsupported_result = |capability: ContentCapabilityView| ContentPreviewResult {
        asset_id: asset.asset_id.clone(),
        version_id: version.version_id.clone(),
        format_id: format_id.clone(),
        subtype: subtype.clone(),
        parse_state,
        preview_state,
        kind: ContentPreviewKind::Unsupported,
        title: title.clone(),
        text: None,
        blocks: Vec::new(),
        sheets: Vec::new(),
        cues: Vec::new(),
        entries: Vec::new(),
        timed: None,
        model: None,
        truncated: false,
        warnings: warnings.clone(),
        capability,
    };
    if crate::content::format_descriptor(&format_id)
        .is_some_and(|descriptor| descriptor.asset_class == AssetClass::TimedMedia)
    {
        let (timeline, units) = {
            let conn = state.db.lock();
            let scope = crate::access::AccessScope::load(&conn, auth)?;
            let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
            let timeline = crate::timed::content_timeline(&conn, &version, ocr_readable)?;
            let units: Vec<ContentUnitRow> = if parsed.unit_id.is_some() || parsed.time_ms.is_some()
            {
                load_units_visible(&conn, &version.version_id, None)?
                    .into_iter()
                    .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
                    .collect()
            } else {
                Vec::new()
            };
            (timeline, units)
        };
        if let Some(unit_id) = &parsed.unit_id
            && !units.iter().any(|unit| &unit.unit_id == unit_id)
        {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        let mut truncated = false;
        let mut blocks = Vec::new();
        if parsed.unit_id.is_some() || parsed.time_ms.is_some() {
            let mut remaining_chars = max_chars as usize;
            let mut selected: Vec<&ContentUnitRow> = units
                .iter()
                .filter(|unit| {
                    if let Some(unit_id) = &parsed.unit_id
                        && &unit.unit_id != unit_id
                    {
                        return false;
                    }
                    if let Some(time_ms) = parsed.time_ms {
                        let start = unit
                            .start_ms
                            .or_else(|| unit.locator.get("start_ms").and_then(Value::as_u64));
                        let end = unit
                            .end_ms
                            .or_else(|| unit.locator.get("end_ms").and_then(Value::as_u64));
                        let Some(start) = start else {
                            return false;
                        };
                        let end = end.unwrap_or(start);
                        let matches = if end > start {
                            (time_ms as u64) >= start && (time_ms as u64) < end
                        } else {
                            (time_ms as u64) == start
                        };
                        if !matches {
                            return false;
                        }
                    }
                    true
                })
                .collect();
            selected.sort_by(|left, right| {
                left.order_index
                    .cmp(&right.order_index)
                    .then_with(|| left.unit_id.cmp(&right.unit_id))
            });
            for unit in selected {
                let Some(text) = &unit.text else {
                    continue;
                };
                if blocks.len() >= limit as usize {
                    truncated = true;
                    break;
                }
                if remaining_chars == 0 {
                    truncated = true;
                    break;
                }
                let (snippet, cut) = truncate_chars(text, remaining_chars.min(MAX_PREVIEW_CHARS));
                if cut {
                    truncated = true;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                blocks.push(shiori_api::ContentPreviewBlock {
                    unit_id: Some(unit.unit_id.clone()),
                    kind: unit.kind.clone(),
                    locator: unit.locator.clone(),
                    page: unit
                        .locator
                        .get("page")
                        .and_then(Value::as_u64)
                        .map(|page| page as u32),
                    text: snippet,
                });
            }
        }
        let result = ContentPreviewResult {
            asset_id: asset.asset_id.clone(),
            version_id: version.version_id.clone(),
            format_id: format_id.clone(),
            subtype: subtype.clone(),
            parse_state,
            preview_state,
            kind: ContentPreviewKind::TimedTimeline,
            title,
            text: None,
            blocks,
            sheets: Vec::new(),
            cues: Vec::new(),
            entries: Vec::new(),
            timed: Some(timeline),
            model: None,
            truncated,
            warnings,
            capability,
        };
        return serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error));
    }
    if frame_format || parse_state == ContentParseState::Unsupported {
        let result = unsupported_result(capability);
        return serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error));
    }
    let units: Vec<ContentUnitRow> = {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        let ocr_readable = scope.can_read_field(&asset.asset_id, &asset.placement_path, "ocr");
        load_units_visible(&conn, &version.version_id, None)?
            .into_iter()
            .filter(|unit| ocr_readable || unit.kind != "ocr_frame")
            .collect()
    };
    if let Some(unit_id) = &parsed.unit_id
        && !units.iter().any(|unit| &unit.unit_id == unit_id)
    {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let selected: Vec<&ContentUnitRow> = units
        .iter()
        .filter(|unit| {
            if let Some(unit_id) = &parsed.unit_id
                && &unit.unit_id != unit_id
            {
                return false;
            }
            if let Some(page) = parsed.page
                && unit.locator.get("page").and_then(Value::as_u64) != Some(page as u64)
            {
                return false;
            }
            true
        })
        .collect();
    let mut truncated = false;
    let mut remaining_chars = max_chars as usize;
    let result = match format_id.as_str() {
        "csv" | "tsv" => {
            let row_count = profile
                .statistics
                .get("row_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let column_count = (profile
                .statistics
                .get("column_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize)
                .min(MAX_TABLE_COLUMNS);
            let max_rows = limit as usize;
            let rows_truncated = row_count > max_rows;
            // Only materialize the visible slice; ragged inputs can declare many
            // empty rows without spending the cell budget, so a full grid is
            // attacker-controlled memory.
            let visible_rows = row_count.min(max_rows);
            let mut cells: BTreeMap<(usize, usize), String> = BTreeMap::new();
            for unit in &selected {
                let row = unit.locator.get("row").and_then(Value::as_u64).unwrap_or(0) as usize;
                let column = unit
                    .locator
                    .get("column")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                if row < visible_rows && column < column_count {
                    cells.insert((row, column), unit.text.clone().unwrap_or_default());
                }
            }
            let mut rows = Vec::with_capacity(visible_rows);
            let mut chars_used = 0usize;
            let mut char_truncated = false;
            for row in 0..visible_rows {
                let mut out_row = vec![String::new(); column_count];
                for (column, cell) in out_row.iter_mut().enumerate() {
                    let Some(cell_text) = cells.remove(&(row, column)) else {
                        continue;
                    };
                    if cell_text.is_empty() {
                        continue;
                    }
                    let cell_chars = cell_text.chars().count();
                    let remaining = (max_chars as usize).saturating_sub(chars_used);
                    if cell_chars <= remaining {
                        chars_used += cell_chars;
                        *cell = cell_text;
                    } else if remaining > 0 {
                        let (snippet, _) = truncate_chars(&cell_text, remaining);
                        chars_used += snippet.chars().count();
                        *cell = snippet;
                        char_truncated = true;
                    } else {
                        char_truncated = true;
                    }
                }
                rows.push(out_row);
            }
            let table_truncated = rows_truncated || char_truncated;
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::Table,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: vec![shiori_api::ContentPreviewSheet {
                    name: "default".to_string(),
                    columns: column_count as u32,
                    rows,
                    truncated: table_truncated,
                }],
                cues: Vec::new(),
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated: table_truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        "srt" | "webvtt" | "ass" => {
            let mut cues = Vec::new();
            let mut cue_truncated = false;
            for unit in &selected {
                let start_ms = unit
                    .locator
                    .get("start_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let end_ms = unit
                    .locator
                    .get("end_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                if let Some(time_ms) = parsed.time_ms {
                    let matches = if end_ms > start_ms {
                        time_ms >= start_ms && time_ms < end_ms
                    } else {
                        time_ms == start_ms
                    };
                    if !matches {
                        continue;
                    }
                }
                if cues.len() >= limit as usize {
                    cue_truncated = true;
                    break;
                }
                let text = unit.text.clone().unwrap_or_default();
                let (snippet, cut) = truncate_chars(&text, remaining_chars.min(512));
                if cut {
                    truncated = true;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                cues.push(shiori_api::ContentPreviewCue {
                    unit_id: Some(unit.unit_id.clone()),
                    locator: unit.locator.clone(),
                    start_ms,
                    end_ms,
                    text: snippet,
                });
            }
            if cue_truncated {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::Subtitles,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                cues,
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        "zip" => {
            let mut entries = Vec::new();
            let mut entry_truncated = false;
            for unit in &selected {
                if entries.len() >= limit as usize {
                    entry_truncated = true;
                    break;
                }
                let path = unit
                    .locator
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let directory = unit
                    .locator
                    .get("directory")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let stats_entry = profile
                    .statistics
                    .get("entries")
                    .and_then(Value::as_array)
                    .and_then(|entries| {
                        entries.iter().find(|entry| {
                            entry.get("path").and_then(Value::as_str) == Some(path.as_str())
                        })
                    });
                let size_bytes = stats_entry
                    .and_then(|entry| entry.get("size_bytes"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let compressed_size = stats_entry
                    .and_then(|entry| entry.get("compressed_size"))
                    .and_then(Value::as_u64);
                let compression = stats_entry
                    .and_then(|entry| entry.get("compression"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let text = match &unit.text {
                    Some(text) => {
                        let (snippet, cut) = truncate_chars(text, remaining_chars.min(1024));
                        if cut {
                            truncated = true;
                        }
                        remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                        Some(snippet)
                    }
                    None => None,
                };
                entries.push(shiori_api::ContentPreviewEntry {
                    path,
                    directory,
                    size_bytes,
                    compressed_size,
                    compression,
                    text,
                });
            }
            if entry_truncated || selected.len() > entries.len() {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::ArchiveEntries,
                title: title.clone(),
                text: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                cues: Vec::new(),
                entries,
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
        _ => {
            let mut blocks = Vec::new();
            let mut block_truncated = false;
            let text_unit_count = selected.iter().filter(|unit| unit.text.is_some()).count();
            for unit in &selected {
                let Some(text) = &unit.text else {
                    continue;
                };
                if blocks.len() >= limit as usize {
                    block_truncated = true;
                    break;
                }
                let (snippet, cut) = truncate_chars(text, remaining_chars.min(MAX_PREVIEW_CHARS));
                if cut {
                    truncated = true;
                }
                if snippet.is_empty() {
                    truncated = true;
                    break;
                }
                remaining_chars = remaining_chars.saturating_sub(snippet.chars().count());
                let page = unit
                    .locator
                    .get("page")
                    .and_then(Value::as_u64)
                    .map(|page| page as u32);
                blocks.push(shiori_api::ContentPreviewBlock {
                    unit_id: Some(unit.unit_id.clone()),
                    kind: unit.kind.clone(),
                    locator: unit.locator.clone(),
                    page,
                    text: snippet,
                });
            }
            if block_truncated || text_unit_count > blocks.len() {
                truncated = true;
            }
            ContentPreviewResult {
                asset_id: asset.asset_id.clone(),
                version_id: version.version_id.clone(),
                format_id: format_id.clone(),
                subtype: subtype.clone(),
                parse_state,
                preview_state,
                kind: ContentPreviewKind::DocumentText,
                title: title.clone(),
                text: None,
                blocks,
                sheets: Vec::new(),
                cues: Vec::new(),
                entries: Vec::new(),
                timed: None,
                model: None,
                truncated,
                warnings: warnings.clone(),
                capability,
            }
        }
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn previews_model(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
) -> (Result<Value, ApiError>, bool) {
    let result = (|| -> Result<Value, ApiError> {
        let parsed: shiori_api::PreviewsModelParams = params::deserialize(values)?;
        if parsed.asset_id.is_empty() {
            return Err(params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"));
        }
        if let Some(version_id) = &parsed.version_id
            && version_id.is_empty()
        {
            return Err(params::invalid_params("version_id must not be empty")
                .with_detail("field", "version_id")
                .with_detail("reason", "invalid_value"));
        }
        let (asset, version) =
            resolve_content_target(state, auth, &parsed.asset_id, parsed.version_id.as_deref())?;
        let descriptor = format_id_for_version_backed(state, &version)?;
        if descriptor.asset_class != AssetClass::Model {
            let preview_method = if descriptor.capabilities.frames {
                "previews.get"
            } else if descriptor.asset_class == AssetClass::TimedMedia {
                "previews.timed"
            } else {
                "content.preview"
            };
            return Err(ApiError::new(
                ErrorCode::UnsupportedType,
                "previews.model is only supported for model packages",
            )
            .with_detail("reason", "unsupported_asset_class")
            .with_detail(
                "asset_class",
                crate::assets::asset_class_as_str(descriptor.asset_class),
            )
            .with_detail("preview_method", preview_method));
        }
        ensure_derived_not_paused(state)?;
        let selector = parsed.selector.unwrap_or_default();
        let (manifest, bytes) = model::render::build_model_preview(
            state,
            &asset.asset_id,
            &version,
            &selector,
            None,
            Some(descriptor.format_id),
        )?;
        let image_sha256 = model::render::write_model_preview_cache(state, &manifest, &bytes)?;
        let inline = if parsed.inline.unwrap_or(false) {
            Some(shiori_api::InlinePreview {
                preview: manifest.clone(),
                mime: "image/png".to_string(),
                byte_length: bytes.len() as u64,
                image_sha256,
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            })
        } else {
            None
        };
        let result = shiori_api::PreviewsModelResult {
            preview: manifest,
            inline,
        };
        serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
    })();
    (result, false)
}

fn format_id_for_version_backed(
    state: &CoreState,
    version: &VersionRow,
) -> Result<&'static FormatDescriptor, ApiError> {
    let conn = state.db.lock();
    if let Some(stored) = load_profile_view(&conn, &version.version_id)?
        && let Some(descriptor) = format_descriptor(&stored.profile.format_id)
    {
        return Ok(descriptor);
    }
    drop(conn);
    let files = package_files_for_version(state, version)?;
    let primary = files
        .iter()
        .find(|file| file.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    Ok(detect_format(primary, &files))
}

fn previews_out_push(
    previews: &mut Vec<shiori_api::ContentModelPreviewRef>,
    preview_id: String,
    kind: shiori_api::PreviewKind,
    selector: Value,
    renderer: shiori_api::ProcessorRef,
    fallback: Option<String>,
) {
    previews.push(shiori_api::ContentModelPreviewRef {
        preview_id,
        kind,
        selector,
        renderer,
        fallback,
    });
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    if max_chars == 0 {
        return (String::new(), !text.is_empty());
    }
    let mut out = String::new();
    let mut truncated = false;
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
    }
    (out, truncated)
}

/// Returns the content format identity used by search snapshot/facets.
pub(crate) fn search_format_identity(
    conn: &Connection,
    version: &VersionRow,
) -> Result<(Option<String>, Option<String>), ApiError> {
    if let Some(stored) = load_profile_view(conn, &version.version_id)? {
        return Ok((Some(stored.profile.format_id), stored.profile.subtype));
    }
    let primary_png = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .is_some_and(|file_ref| file_ref.mime == "image/png");
    if primary_png {
        let subtype = match version.frame_map.mode {
            FrameStructureMode::Single => "single",
            FrameStructureMode::Grid => "grid",
            FrameStructureMode::Explicit => "explicit",
            FrameStructureMode::Files => "files",
            FrameStructureMode::None => "none",
        };
        return Ok((Some("png".to_string()), Some(subtype.to_string())));
    }
    Ok((None, None))
}

/// Structural model facts used by search filters and facets.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModelSearchFacts {
    pub family: String,
    pub actions: Vec<String>,
    pub skins: Vec<String>,
    pub expressions: Vec<String>,
    pub materials: Vec<String>,
    pub motion_groups: Vec<String>,
}

pub(crate) fn load_model_search_facts(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<ModelSearchFacts>, ApiError> {
    let Some(stored) = load_profile_view(conn, version_id)? else {
        return Ok(None);
    };
    let Some(descriptor) = format_descriptor(&stored.profile.format_id) else {
        return Ok(None);
    };
    if descriptor.asset_class != AssetClass::Model {
        return Ok(None);
    }
    let statistics = &stored.profile.statistics;
    let family = statistics
        .get("family")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| model::family_for_format_id(&stored.profile.format_id).to_string());
    Ok(Some(ModelSearchFacts {
        family,
        actions: model::strings_from_statistics(statistics, "action_names"),
        skins: model::strings_from_statistics(statistics, "skin_names"),
        expressions: model::strings_from_statistics(statistics, "expression_names"),
        materials: model::strings_from_statistics(statistics, "material_names"),
        motion_groups: model::strings_from_statistics(statistics, "motion_group_names"),
    }))
}

/// Serializes content units for the derived lexical search document.
pub(crate) fn content_doc_json(conn: &Connection, version_id: &str) -> Result<String, ApiError> {
    let units = load_units_visible(conn, version_id, None)?;
    let payload: Vec<Value> = units
        .into_iter()
        .filter_map(|unit| {
            let text = unit.text?;
            if text.is_empty() {
                return None;
            }
            Some(json!({
                "unit_id": unit.unit_id,
                "order_index": unit.order_index,
                "kind": unit.kind,
                "file_role": assets::role_as_str(unit.file_role),
                "ordinal": unit.ordinal,
                "relative_path": unit.relative_path,
                "locator": unit.locator,
                "text": text,
                "text_sha256": unit.text_sha256,
                "track_id": unit.track_id,
                "start_ms": unit.start_ms,
                "end_ms": unit.end_ms,
            }))
        })
        .collect();
    Ok(crate::store::canonical_json(&Value::Array(payload)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentDocEntry {
    pub unit_id: String,
    pub order_index: u32,
    pub kind: String,
    pub file_role: FileRole,
    pub ordinal: u32,
    pub relative_path: Option<String>,
    pub locator: Value,
    pub text: String,
    pub text_sha256: Option<String>,
    pub track_id: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

pub(crate) fn parse_content_doc_json(raw: &str) -> Result<Vec<ContentDocEntry>, ApiError> {
    if raw.trim().is_empty() || raw.trim() == "[]" {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| db::internal_error("search content_json decode", error))?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for item in items {
        let Some(unit_id) = item.get("unit_id").and_then(Value::as_str) else {
            continue;
        };
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if text.is_empty() {
            continue;
        }
        let file_role = item
            .get("file_role")
            .and_then(Value::as_str)
            .and_then(assets::parse_role)
            .unwrap_or(FileRole::Primary);
        entries.push(ContentDocEntry {
            unit_id: unit_id.to_string(),
            order_index: item.get("order_index").and_then(Value::as_u64).unwrap_or(0) as u32,
            kind: item
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string(),
            file_role,
            ordinal: item.get("ordinal").and_then(Value::as_u64).unwrap_or(0) as u32,
            relative_path: item
                .get("relative_path")
                .and_then(Value::as_str)
                .map(str::to_string),
            locator: item.get("locator").cloned().unwrap_or(json!({})),
            text,
            text_sha256: item
                .get("text_sha256")
                .and_then(Value::as_str)
                .map(str::to_string),
            track_id: item
                .get("track_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            start_ms: item.get("start_ms").and_then(Value::as_u64).or_else(|| {
                item.get("locator")
                    .and_then(|l| l.get("start_ms"))
                    .and_then(Value::as_u64)
            }),
            end_ms: item.get("end_ms").and_then(Value::as_u64).or_else(|| {
                item.get("locator")
                    .and_then(|l| l.get("end_ms"))
                    .and_then(Value::as_u64)
            }),
        });
    }
    Ok(entries)
}

#[allow(dead_code)]
fn _content_placeholder(_: HashMap<String, String>, _: FileRefView, _: &Path) {}

/// Re-derives missing content profiles/units before read paths that
/// synthesize search snapshots or facets. Runs entirely outside any database
/// lock and is a no-op while derived processing is paused.
pub(crate) fn repair_missing_content_for_read(state: &CoreState) -> Result<u64, ApiError> {
    {
        let conn = state.db.lock();
        if crate::derived::derived_paused_conn(&conn)? {
            return Ok(0);
        }
    }
    match repair_missing_content(state) {
        Ok(count) => Ok(count),
        Err(error) => {
            crate::log::warn(
                "content_repair_failed",
                &[
                    ("error_code", Value::String(error.code.as_str().to_string())),
                    ("message", Value::String(error.message.clone())),
                ],
            );
            Ok(0)
        }
    }
}

/// Re-derives content profiles/units for active non-PNG versions whose
/// derived content rows are missing (for example after manual derived
/// cleanup). Runs parsing outside any database lock.
pub(crate) fn repair_missing_content(state: &CoreState) -> Result<u64, ApiError> {
    let active: Vec<(String, String)> = {
        let conn = state.db.lock();
        let mut statement = db::map_db(
            "content repair active prepare",
            conn.prepare(
                "SELECT a.asset_id, a.current_version_id
                 FROM assets a JOIN asset_versions v ON v.version_id = a.current_version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
                   AND NOT EXISTS (
                     SELECT 1 FROM content_profiles cp WHERE cp.version_id = a.current_version_id
                   )
                 ORDER BY a.asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("content repair active query", rows)?
    };
    let mut repaired = 0u64;
    for (asset_id, version_id) in active {
        let loaded = {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &asset_id)?;
            let version = assets::load_version(&conn, &version_id)?;
            match (asset, version) {
                (Some(asset), Some(version)) => Some((asset, version)),
                _ => None,
            }
        };
        let Some((asset, version)) = loaded else {
            continue;
        };
        let primary_is_png = version
            .file_refs
            .iter()
            .find(|file_ref| file_ref.role == FileRole::Primary)
            .is_some_and(|file_ref| file_ref.mime == "image/png");
        if primary_is_png {
            continue;
        }
        let files = package_files_for_version(state, &version)?;
        let Some(primary) = files
            .iter()
            .find(|file| file.role == FileRole::Primary)
            .cloned()
        else {
            continue;
        };
        let temp_dir = state.library.root().join("tmp").join("content");
        let parsed = parse_package(&primary, &files, &temp_dir)?;
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        insert_parsed_content_tx(
            &tx,
            &version.version_id,
            &asset.asset_id,
            &parsed,
            &now_text,
        )?;
        db::map_db("transaction commit", tx.commit())?;
        repaired += 1;
    }
    Ok(repaired)
}

#[cfg(test)]
mod tests {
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
    }
}
