//! `assets.get` requests, asset views and machine suggestions.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::model::{AssetView, BatchStatus};

// ---------------------------------------------------------------------------
// assets.get
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetGetRequest {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetsGetParams {
    pub items: Vec<AssetGetRequest>,
    /// Attach the current version's machine suggestions to each item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_suggestions: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetGetItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetView>,
    /// Present only when requested and a valid suggestion exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<MachineSuggestions>,
}

/// Derived machine suggestions for an asset's current version. They belong
/// to the derived layer and never count as authoritative metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineSuggestions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticSuggestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SuggestionSource>,
    /// Frames with a current valid OCR result; omitted when zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_frame_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticSuggestion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub applicable_scenes: Vec<String>,
    #[serde(default)]
    pub avoid_scenes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_hints: Option<StageHints>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    pub coverage: SuggestionCoverageState,
    #[serde(default)]
    pub frames_seen: Vec<String>,
}

/// How much of the target frame sequence a semantic suggestion covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionCoverageState {
    Full,
    Partial,
}

/// Identity of the provider run that produced a suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionSource {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub input_digest: String,
}

/// Stage selectors of a semantic suggestion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageHints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_frame: Option<StageHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_frame: Option<StageHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_frame: Option<StageHint>,
}

/// A stage selector is a frame key or a one-based label, as returned by the
/// provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StageHint {
    FrameKey(String),
    Label(u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetsGetResult {
    pub items: Vec<AssetGetItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}
