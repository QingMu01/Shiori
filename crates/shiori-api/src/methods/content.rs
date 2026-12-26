//! Content formats, profiles, units and controlled preview (contract §8.52+).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::media::MediaIndexStatusView;
use crate::model::{
    AssetClass, FileRole, InlinePreview, ModelPreviewSelector, PreviewKind, PreviewManifest,
    ProcessorRef, TimedTrackView,
};

// ---------------------------------------------------------------------------
// content formats, profiles, units and controlled preview (phase 5.1)
// ---------------------------------------------------------------------------
/// Default number of text characters returned by `content.read_unit` and
/// `content.preview` excerpts.
pub const DEFAULT_CONTENT_TEXT_CHARS: u32 = 4096;

/// Maximum characters accepted by `content.read_unit` and `content.preview`.
pub const MAX_CONTENT_TEXT_CHARS: u32 = 65_536;

/// Default page size for `content.units` and inline `content.inspect` units.
pub const DEFAULT_CONTENT_UNITS_LIMIT: u32 = 50;

/// Maximum page size for `content.units` and inline `content.inspect` units.
pub const MAX_CONTENT_UNITS_LIMIT: u32 = 200;

/// Parameters for `previews.model` (contract §8.64).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewsModelParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<ModelPreviewSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewsModelResult {
    pub preview: PreviewManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<InlinePreview>,
}

/// Renderer registration reported by `content.formats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentRendererInfo {
    pub id: String,
    pub version: String,
    pub asset_subtype: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentModelTextureView {
    pub file_role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRenderState {
    pub available: bool,
    /// `ready`, `partial`, `unsupported` or `failed`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<ProcessorRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentModelSummary {
    pub family: String,
    pub format_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(default)]
    pub statistics: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<ContentDependency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expressions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub motion_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub textures: Vec<ContentModelTextureView>,
    pub readable: bool,
    pub renderable: bool,
    pub render_state: ModelRenderState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentModelPreviewRef {
    pub preview_id: String,
    pub kind: PreviewKind,
    pub selector: Value,
    pub renderer: ProcessorRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentModelPreview {
    #[serde(flatten)]
    pub summary: ContentModelSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previews: Vec<ContentModelPreviewRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentParseState {
    Parsed,
    Partial,
    Unsupported,
    ToolMissing,
    Failed,
}

impl ContentParseState {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentParseState::Parsed => "parsed",
            ContentParseState::Partial => "partial",
            ContentParseState::Unsupported => "unsupported",
            ContentParseState::ToolMissing => "tool_missing",
            ContentParseState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentPreviewState {
    Ready,
    Partial,
    Unsupported,
    ToolMissing,
    Failed,
}

impl ContentPreviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentPreviewState::Ready => "ready",
            ContentPreviewState::Partial => "partial",
            ContentPreviewState::Unsupported => "unsupported",
            ContentPreviewState::ToolMissing => "tool_missing",
            ContentPreviewState::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentWarning {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentToolView {
    pub id: String,
    pub required: bool,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentDependency {
    pub kind: String,
    pub path: String,
    pub present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_role: Option<FileRole>,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub file_ordinal: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentProfileView {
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
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentCapabilityView {
    pub supported: bool,
    pub asset_class: AssetClass,
    pub format_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub parse_state: ContentParseState,
    pub preview_state: ContentPreviewState,
    pub supported_versions: Vec<String>,
    #[serde(default)]
    pub limitations: Vec<String>,
    #[serde(default)]
    pub tools: Vec<ContentToolView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_via: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFormatCapabilities {
    pub parse: bool,
    pub preview: bool,
    pub frames: bool,
    pub locations: bool,
    pub export_source: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFormatInfo {
    pub format_id: String,
    pub display_name: String,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub supported_versions: Vec<String>,
    pub extensions: Vec<String>,
    pub mime_types: Vec<String>,
    pub parser: ProcessorRef,
    pub capabilities: ContentFormatCapabilities,
    pub tools: Vec<ContentToolView>,
    pub limitations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renderers: Vec<ContentRendererInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentClassInfo {
    pub class_id: String,
    pub label: String,
    pub supported: bool,
    pub frame_based: bool,
    pub description: String,
    pub formats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentFormatsResult {
    pub formats: Vec<ContentFormatInfo>,
    pub asset_classes: Vec<ContentClassInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentInspectParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_units: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentUnitsSummary {
    pub total: u32,
    pub text_units: u32,
    #[serde(default)]
    pub kinds: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentUnitView {
    pub unit_id: String,
    pub kind: String,
    pub order_index: u32,
    pub file_role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub locator: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    pub text_length: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentUnitsPage {
    pub asset_id: String,
    pub version_id: String,
    pub items: Vec<ContentUnitView>,
    pub total: u32,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentInspectResult {
    pub asset_id: String,
    pub version_id: String,
    pub capability: ContentCapabilityView,
    pub profile: ContentProfileView,
    pub units_summary: ContentUnitsSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<ContentUnitsPage>,
    /// Probed timed-media tracks; omitted for non-timed content.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<TimedTrackView>,
    /// Media index job state for timed media; omitted before or without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_index: Option<MediaIndexStatusView>,
    /// Model structural summary; omitted for non-model assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ContentModelSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentUnitsParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentReadUnitParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub unit_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentReadUnitResult {
    pub asset_id: String,
    pub version_id: String,
    pub unit_id: String,
    pub kind: String,
    pub locator: Value,
    pub file_role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub offset: u32,
    pub chars_returned: u32,
    pub total_chars: u32,
    pub truncated: bool,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentPreviewKind {
    DocumentText,
    Table,
    Subtitles,
    ArchiveEntries,
    TimedTimeline,
    Model,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentTimedTimeline {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<TimedTrackView>,
    pub preview_via: String,
    #[serde(default)]
    pub audition_via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_index: Option<MediaIndexStatusView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_counts: Vec<ContentTimedUnitCount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentTimedUnitCount {
    pub track_id: Option<String>,
    pub kind: String,
    pub count: u32,
}

impl ContentPreviewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentPreviewKind::DocumentText => "document_text",
            ContentPreviewKind::Table => "table",
            ContentPreviewKind::Subtitles => "subtitles",
            ContentPreviewKind::ArchiveEntries => "archive_entries",
            ContentPreviewKind::TimedTimeline => "timed_timeline",
            ContentPreviewKind::Model => "model",
            ContentPreviewKind::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentPreviewParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Requested preview kind; model assets accept `model` (or omit it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ContentPreviewKind>,
    /// Optional model preview selector (only valid for model assets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<ModelPreviewSelector>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentPreviewBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    pub kind: String,
    pub locator: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentPreviewSheet {
    pub name: String,
    pub columns: u32,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentPreviewCue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    pub locator: Value,
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentPreviewEntry {
    pub path: String,
    pub directory: bool,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentPreviewResult {
    pub asset_id: String,
    pub version_id: String,
    pub format_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub parse_state: ContentParseState,
    pub preview_state: ContentPreviewState,
    pub kind: ContentPreviewKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<ContentPreviewBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<ContentPreviewSheet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<ContentPreviewCue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ContentPreviewEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed: Option<ContentTimedTimeline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ContentModelPreview>,
    pub truncated: bool,
    #[serde(default)]
    pub warnings: Vec<ContentWarning>,
    pub capability: ContentCapabilityView,
}
