//! Preview and raw content reads (`previews.*`, `content.read`).

use serde::{Deserialize, Serialize};

use crate::model::{
    FileRole, InlinePreview, PreviewBackground, PreviewKind, PreviewManifest, Rational,
};

/// Allowed range for `max_size` on `previews.read` and search preview
/// requests. Thumbnails only downscale the returned PNG bytes; manifests and
/// `preview_id` stay unchanged.
pub const MIN_PREVIEW_MAX_SIZE: u32 = 16;
pub const MAX_PREVIEW_MAX_SIZE: u32 = 2048;

/// Frame selection strategy for `kind = "frame"` previews when `frame_key`
/// is omitted (contract §8.16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameSelector {
    /// Prefer the derived representative frame and fall back to the first
    /// non-empty frame of the default sequence or FrameMap.
    Representative,
}

// ---------------------------------------------------------------------------
// previews / content
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewsGetParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    pub kind: PreviewKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_selector: Option<FrameSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PreviewBackground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewReadParams {
    pub preview_id: String,
    /// Optional longest-side cap for the returned PNG bytes. When the stored
    /// preview is larger, Core returns a deterministic downsampled thumbnail
    /// while keeping the manifest and `preview_id` unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewReadResult {
    pub preview: PreviewManifest,
    pub mime: String,
    pub byte_length: u64,
    pub image_sha256: String,
    pub data_base64: String,
}

/// Parameters for `previews.timed` (contract §8.61).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewsTimedParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PreviewKind>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub sample_rate_hz: Rational,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PreviewBackground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewsTimedResult {
    pub preview: PreviewManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<InlinePreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentReadParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_role: Option<FileRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentReadResult {
    pub asset_id: String,
    pub version_id: String,
    pub file_role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    pub name: String,
    pub mime: String,
    pub sha256: String,
    pub total_size: u64,
    pub offset: u64,
    pub bytes_returned: u64,
    pub truncated: bool,
    pub encoding: String,
    pub data_base64: String,
}
