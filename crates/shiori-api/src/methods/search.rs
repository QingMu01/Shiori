//! `assets.search`, `assets.find_similar` and `facets.list` (contract §8.14).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::analysis::is_zero_u64;
use super::candidates::CandidateItemState;
use super::rights::{RightsReviewStatus, RightsStatus};
use crate::model::{
    AssetClass, FileRole, FrameStructureMode, InlinePreview, PreviewBackground, PreviewKind,
    PreviewRef, ProcessingStatus, Rational, RelationRef, Size, TimedTrackKind,
};

// ---------------------------------------------------------------------------
// assets.search
// ---------------------------------------------------------------------------
/// Structured hard filters. Every explicitly supplied condition on a fact
/// that is unknown for a candidate excludes that candidate. Sequence-related
/// conditions (`playback_frame_count`, `fps`, `loop`) must be satisfied by the
/// same Sequence.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<AssetClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Exact content-profile format identifier (for example `csv` or
    /// `aseprite_json`). Assets without a content profile never match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_id: Option<String>,
    /// Exact content-profile subtype. Assets without a profile never match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_subtype: Option<String>,
    /// Model package family (`3d`, `spine` or `live2d`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_family: Option<String>,
    /// Exact model animation/action name (`3d` animations, Spine animations or Live2D motions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_action: Option<String>,
    /// Exact Spine skin (or glTF skin) name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_skin: Option<String>,
    /// Exact Live2D expression name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_expression: Option<String>,
    /// Exact model material name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_material: Option<String>,
    /// Exact Live2D motion group name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_motion_group: Option<String>,
    /// Source image width (`source_width`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Source image height (`source_height`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Single frame / cell size (`cell_width` x `cell_height`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_size: Option<Size>,
    /// Matches actual transparent pixels (`transparent_pixel_count > 0` for
    /// `true`, `== 0` for `false`), not merely the alpha channel presence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_alpha_channel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_structure_mode: Option<FrameStructureMode>,
    /// Number of FrameMap slots, including confirmed empty slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_count: Option<u32>,
    /// Number of frames in a matching Sequence (includes empty slots if the
    /// sequence lists them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_frame_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_play: Option<bool>,
    /// Every listed authoritative metadata field must be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_fields: Option<Vec<String>>,
    /// Asset must carry every listed normalized tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// Asset must be a member of every listed collection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ids: Option<Vec<String>>,
    /// Exact match on the trimmed authoritative `series`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// Exact match on the trimmed authoritative `category`. Missing or blank
    /// categories never match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Derived rights status (`valid`, `expired` or `unknown`, derived from
    /// the known `valid_until` fact). Unknown facts never match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights_status: Option<RightsStatus>,
    /// Exact known `review_status` value (`unknown`, `unreviewed`,
    /// `accepted` or `rejected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights_review_status: Option<RightsReviewStatus>,
    /// Exact known `license_scope` value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights_license_scope: Option<String>,
    /// Exact known `responsible_party` value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights_responsible_party: Option<String>,
    /// Every listed rights field must be explicitly unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights_missing_fields: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchPreviewRequest {
    pub kind: PreviewKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PreviewBackground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    /// Optional longest-side cap for returned preview PNG bytes (inline
    /// previews and `PreviewRef.max_size`). Manifests stay unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchResultLevel {
    #[default]
    Asset,
    Frame,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<SearchPreviewRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_level: Option<SearchResultLevel>,
}

impl SearchParams {
    pub fn result_level(&self) -> SearchResultLevel {
        self.result_level.unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftIntent {
    pub kind: String,
    pub value: String,
    pub term: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasMatch {
    pub canonical: String,
    pub matched: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchInterpretation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_query: Option<String>,
    pub terms: Vec<String>,
    pub explicit_filters: SearchFilters,
    #[serde(default)]
    pub parsed_constraints: SearchFilters,
    pub effective_filters: SearchFilters,
    #[serde(default)]
    pub soft_intents: Vec<SoftIntent>,
    #[serde(default)]
    pub alias_matches: Vec<AliasMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_direction: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    Lexical,
    TextVector,
    VisualVector,
    FrameIndex,
    Rerank,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl RetrievalMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RetrievalMode::Lexical => "lexical",
            RetrievalMode::TextVector => "text_vector",
            RetrievalMode::VisualVector => "visual_vector",
            RetrievalMode::FrameIndex => "frame_index",
            RetrievalMode::Rerank => "rerank",
            RetrievalMode::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for RetrievalMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "lexical" => RetrievalMode::Lexical,
            "text_vector" => RetrievalMode::TextVector,
            "visual_vector" => RetrievalMode::VisualVector,
            "frame_index" => RetrievalMode::FrameIndex,
            "rerank" => RetrievalMode::Rerank,
            _ => RetrievalMode::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalCoverage {
    pub total_active: u64,
    pub lexical_indexed: u64,
    #[serde(default)]
    pub semantic_indexed: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub semantic_partial: u64,
    #[serde(default)]
    pub derived_features_indexed: u64,
    pub text_vector_indexed: u64,
    pub visual_vector_indexed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_head_generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_head_generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_space_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalSearchService {
    /// `used` when the independent search service supplied lexical candidates
    /// and `fallback` when Core degraded to the in-process lexical path.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalInfo {
    pub modes_used: Vec<RetrievalMode>,
    pub coverage: RetrievalCoverage,
    #[serde(default)]
    pub notes: Vec<String>,
    /// Present only when the optional independent search service was enabled
    /// for this query (contract §8.68); omitted for old clients and when
    /// disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_service: Option<RetrievalSearchService>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HitReasonKind {
    Lexical,
    Filter,
    Semantic,
    Derived,
    TextVector,
    VisualVector,
    Frame,
    Rerank,
    Similar,
    Content,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl HitReasonKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HitReasonKind::Lexical => "lexical",
            HitReasonKind::Filter => "filter",
            HitReasonKind::Semantic => "semantic",
            HitReasonKind::Derived => "derived",
            HitReasonKind::TextVector => "text_vector",
            HitReasonKind::VisualVector => "visual_vector",
            HitReasonKind::Frame => "frame",
            HitReasonKind::Rerank => "rerank",
            HitReasonKind::Similar => "similar",
            HitReasonKind::Content => "content",
            HitReasonKind::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for HitReasonKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "lexical" => HitReasonKind::Lexical,
            "filter" => HitReasonKind::Filter,
            "semantic" => HitReasonKind::Semantic,
            "derived" => HitReasonKind::Derived,
            "text_vector" => HitReasonKind::TextVector,
            "visual_vector" => HitReasonKind::VisualVector,
            "frame" => HitReasonKind::Frame,
            "rerank" => HitReasonKind::Rerank,
            "similar" => HitReasonKind::Similar,
            "content" => HitReasonKind::Content,
            _ => HitReasonKind::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitReason {
    pub kind: HitReasonKind,
    pub field: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchFacts {
    pub source_width: u32,
    pub source_height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_height: Option<u32>,
    pub frame_structure_mode: FrameStructureMode,
    pub slot_count: u32,
    pub empty_slot_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_frame_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_durations_ms: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_duration_ms: Option<f64>,
    #[serde(rename = "loop", default, skip_serializing_if = "Option::is_none")]
    pub loop_play: Option<bool>,
    pub has_alpha_channel: bool,
    pub transparent_pixel_count: u64,
    pub is_fully_opaque: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchCard {
    pub asset_id: String,
    pub version_id: String,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Present only when the authoritative series is non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<RelationRef>,
    pub facts: SearchFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_frame_key: Option<String>,
    /// Present only for frame-level result cards; asset-level cards omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_level: Option<SearchResultLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_label: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<f64>,
    #[serde(default)]
    pub reasons: Vec<HitReason>,
    pub processing: ProcessingStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_ref: Option<PreviewRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview: Option<InlinePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similar_reference: Option<SimilarReferenceMatch>,
    /// Locatable document/bundle content hits (unit id, locator and snippet).
    /// Present only when document content matched the query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_locations: Option<Vec<ContentLocation>>,
    /// Best timed-media match (subtitle, transcript, OCR or visual frame).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_match: Option<TimedMatch>,
    /// All distinct timed-media matches ordered by strength/timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timed_matches: Vec<TimedMatch>,
}

/// Why a timed-media region matched a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimedHitBasis {
    Subtitle,
    Transcript,
    Ocr,
    FrameVisual,
    Similar,
    Unknown,
}

impl TimedHitBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            TimedHitBasis::Subtitle => "subtitle",
            TimedHitBasis::Transcript => "transcript",
            TimedHitBasis::Ocr => "ocr",
            TimedHitBasis::FrameVisual => "frame_visual",
            TimedHitBasis::Similar => "similar",
            TimedHitBasis::Unknown => "unknown",
        }
    }
}

/// Time range inside a timed-media track that matched a query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedMatch {
    pub track_id: String,
    pub track_kind: TimedTrackKind,
    pub start_ms: u64,
    pub end_ms: u64,
    pub hit_basis: TimedHitBasis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_pts_ticks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_base: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f64>,
}

/// One locatable hit inside a document or bundle content unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentLocation {
    pub unit_id: String,
    pub kind: String,
    pub locator: Value,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    pub file_role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
}

/// Reference match metadata attached to `find_similar` cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimilarReferenceMatch {
    pub reference_asset_id: String,
    pub reference_version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_sequence: Option<String>,
    pub similarity: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub interpretation: SearchInterpretation,
    pub items: Vec<SearchCard>,
    pub index_generation: u64,
    pub retrieval: RetrievalInfo,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
    #[serde(default)]
    pub truncation_reasons: Vec<String>,
    /// Number of cards that actually carry an `inline_preview` payload.
    /// Present only when `preview.inline = true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview_returned: Option<u32>,
    /// Number of cards whose inline preview was omitted (unavailable, not
    /// ready or over the inline budget). Present only when
    /// `preview.inline = true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview_omitted: Option<u32>,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

// ---------------------------------------------------------------------------
// assets.find_similar
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindSimilarReference {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    /// Reference time in the timed-media track (ms); selects the frame at
    /// that presentation time when the asset is timed media.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u64>,
    /// Explicit timed-media track id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_set_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindSimilarGranularity {
    #[default]
    Asset,
    Frame,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindSimilarParams {
    pub reference: FindSimilarReference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granularity: Option<FindSimilarGranularity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<SearchFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<SearchPreviewRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_same_asset: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_identical_sources: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Resolved reference used by a similarity query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimilarReferenceInfo {
    pub asset_id: String,
    pub version_id: String,
    /// Reference frames that contributed visual vectors; sorted by frame key.
    pub frames: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_set_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_state: Option<CandidateItemState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FindSimilarResult {
    pub reference: SimilarReferenceInfo,
    pub items: Vec<SearchCard>,
    pub index_generation: u64,
    pub retrieval: RetrievalInfo,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
    #[serde(default)]
    pub truncation_reasons: Vec<String>,
    /// Number of cards that actually carry an `inline_preview` payload.
    /// Present only when `preview.inline = true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview_returned: Option<u32>,
    /// Number of cards whose inline preview was omitted (unavailable, not
    /// ready or over the inline budget). Present only when
    /// `preview.inline = true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_preview_omitted: Option<u32>,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

// ---------------------------------------------------------------------------
// facets.list
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacetsListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<SearchFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FacetValueType {
    Enum,
    Boolean,
    Integer,
    Number,
    String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetValue {
    pub value: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetField {
    pub name: String,
    pub value_type: FacetValueType,
    pub values: Vec<FacetValue>,
    pub unknown_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetsListResult {
    pub fields: Vec<FacetField>,
    pub index_generation: u64,
}
