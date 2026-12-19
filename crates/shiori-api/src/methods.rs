//! Method parameter and result DTOs for every Core API method.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;
use crate::model::*;

// ---------------------------------------------------------------------------
// session.info (used by adapters to learn the effective principal/tier)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWhoAmIResult {
    pub is_admin: bool,
    pub principal: PrincipalRef,
    // The contract returns explicit `null` for admin sessions.
    #[serde(default)]
    pub effective_tier: Option<CapabilityTier>,
    #[serde(default)]
    pub session: Option<SessionInfo>,
}

// ---------------------------------------------------------------------------
// Admin: server, sessions, import roots, maintenance
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownResult {
    pub shutting_down: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueSessionParams {
    pub principal: PrincipalRef,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<CapabilityTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SessionScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<SessionQuota>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueSessionResult {
    pub session: SessionInfo,
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_revoked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListResult {
    pub sessions: Vec<SessionInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshSessionParams {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetTierParams {
    pub session_id: String,
    pub tier: CapabilityTier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevokeSessionParams {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeSessionResult {
    pub session_id: String,
    pub revoked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionResult {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddImportRootParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRootInfo {
    pub root_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub added_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddImportRootResult {
    pub root: ImportRootInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListImportRootsResult {
    pub roots: Vec<ImportRootInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveImportRootParams {
    pub root_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveImportRootResult {
    pub root_id: String,
    pub removed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_age_seconds: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcResult {
    pub removed_blobs: u64,
    pub removed_bytes: u64,
    pub removed_tmp_files: u64,
    pub removed_blob_hashes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedMaintenanceResult {
    pub derived_paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexMaintenanceResult {
    pub index_paused: bool,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsReadParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsReadResult {
    pub events: Vec<Event>,
    pub next_seq: u64,
    pub latest_seq: u64,
    pub oldest_available_seq: u64,
    pub has_more: bool,
    pub gap: bool,
}

// ---------------------------------------------------------------------------
// Import plan / commit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportManifest {
    pub items: Vec<ImportManifestItem>,
}

/// Additional FileRef input for multi-file versions. The primary file always
/// comes from `source`; `role` must not be `primary` and non-primary roles may
/// repeat. Each role's 0-based occurrence in request order is its ordinal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSpec {
    pub role: FileRole,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportManifestItem {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataFields>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_structure: Option<FrameStructureSpec>,
}

/// One input frame for `explicit` / `files` modes. Normalization fills
/// `source_file` (default `primary`), `empty` (default `false`) and, for
/// `files`, a missing `rect` (full referenced file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameSpec {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<FileRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file_ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<bool>,
}

/// Input frame structure for `assets.import.plan`, `assets.import.commit` and
/// `assets.replace_content`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameStructureSpec {
    pub mode: FrameStructureMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<GridSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<FrameSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequences: Option<Vec<SequenceSpec>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceSpec {
    pub name: String,
    pub frames: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_durations_ms: Option<Vec<u32>>,
    #[serde(rename = "loop")]
    pub loop_play: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportPlanParams {
    pub root_id: String,
    pub manifest: ImportManifest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportWarning {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: BTreeMap<String, Value>,
}

impl ImportWarning {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportDraftItem {
    pub asset_class: AssetClass,
    pub source_sha256: String,
    pub size_bytes: u64,
    pub technical_facts: TechnicalFacts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_refs: Vec<FileRefView>,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    pub frame_structure_summary: FrameStructureSummary,
    pub metadata: MetadataFields,
    pub draft_previews: Vec<PreviewManifest>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportPlanItemResult {
    pub index: u32,
    pub source: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default)]
    pub warnings: Vec<ImportWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<ImportDraftItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportPlanResult {
    pub draft_id: String,
    pub expires_at: String,
    pub items: Vec<ImportPlanItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCommitParams {
    pub draft_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCommitResult {
    pub job_id: String,
    pub draft_id: String,
    pub status: JobStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportCommitItemResult {
    pub index: u32,
    pub source: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportCommitJobResult {
    pub draft_id: String,
    pub items: Vec<ImportCommitItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
}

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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetGetItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetsGetResult {
    pub items: Vec<AssetGetItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

// ---------------------------------------------------------------------------
// assets.update_metadata
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateMetadataItem {
    pub asset_id: String,
    pub expected_metadata_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    pub patch: MetadataPatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateMetadataParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    pub items: Vec<UpdateMetadataItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMetadataItemStatus {
    Updated,
    Unchanged,
    WouldUpdate,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateMetadataItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: UpdateMetadataItemStatus,
    #[serde(default)]
    pub changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateMetadataResult {
    pub dry_run: bool,
    pub items: Vec<UpdateMetadataItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

// ---------------------------------------------------------------------------
// assets.replace_content
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceContentParams {
    pub asset_id: String,
    pub expected_version: String,
    pub root_id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_structure: Option<FrameStructureSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

/// Deterministic description of the version that would be created by a
/// `dry_run` replacement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedVersion {
    pub asset_class: AssetClass,
    pub technical_facts: TechnicalFacts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_refs: Vec<FileRefView>,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    pub frame_structure_summary: FrameStructureSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaceContentResult {
    pub asset_id: String,
    pub dry_run: bool,
    pub applied: bool,
    pub previous_version_id: String,
    pub current_version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlannedVersion>,
    #[serde(default)]
    pub warnings: Vec<ImportWarning>,
}

// ---------------------------------------------------------------------------
// assets.trash / assets.restore
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleItemRequest {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleBatchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    pub items: Vec<LifecycleItemRequest>,
}

pub type TrashParams = LifecycleBatchParams;
pub type RestoreParams = LifecycleBatchParams;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleItemStatus {
    Trashed,
    WouldTrash,
    Restored,
    WouldRestore,
    Unchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LifecycleItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub changed: bool,
    pub status: LifecycleItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LifecycleBatchResult {
    pub dry_run: bool,
    pub items: Vec<LifecycleItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalInfo {
    pub modes_used: Vec<RetrievalMode>,
    pub coverage: RetrievalCoverage,
    #[serde(default)]
    pub notes: Vec<String>,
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
    #[serde(default)]
    pub tags: Vec<String>,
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
    pub background: Option<PreviewBackground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewReadParams {
    pub preview_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewReadResult {
    pub preview: PreviewManifest,
    pub mime: String,
    pub byte_length: u64,
    pub image_sha256: String,
    pub data_base64: String,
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

// ---------------------------------------------------------------------------
// jobs.get
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetJobParams {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobResult {
    ImportCommit(ImportCommitJobResult),
    AnalysisBatch(AnalysisBatchJobResult),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub job_id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub attempts: u32,
    pub progress: JobProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub owner: JobOwner,
    pub library_visible: bool,
}

// ---------------------------------------------------------------------------
// Analysis: providers, settings, policies, batches, coverage and usage
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    SemanticAnalysis,
    TextEmbedding,
    VisualEmbedding,
    Ocr,
    /// Usage-ledger-only variant for read-time query embeddings; not a
    /// configured provider capability or policy task.
    QueryEmbedding,
    /// Optional read-time capability of a visual provider.
    MultimodalRerank,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskKind::SemanticAnalysis => "semantic_analysis",
            TaskKind::TextEmbedding => "text_embedding",
            TaskKind::VisualEmbedding => "visual_embedding",
            TaskKind::Ocr => "ocr",
            TaskKind::QueryEmbedding => "query_embedding",
            TaskKind::MultimodalRerank => "multimodal_rerank",
            TaskKind::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for TaskKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "semantic_analysis" => TaskKind::SemanticAnalysis,
            "text_embedding" => TaskKind::TextEmbedding,
            "visual_embedding" => TaskKind::VisualEmbedding,
            "ocr" => TaskKind::Ocr,
            "query_embedding" => TaskKind::QueryEmbedding,
            "multimodal_rerank" => TaskKind::MultimodalRerank,
            _ => TaskKind::Unknown,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisTrigger {
    Auto,
    Manual,
    Scheduled,
}

impl AnalysisTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisTrigger::Auto => "auto",
            AnalysisTrigger::Manual => "manual",
            AnalysisTrigger::Scheduled => "scheduled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisProviderKind {
    HttpJson,
}

impl AnalysisProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisProviderKind::HttpJson => "http_json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisWindow {
    pub start_local: String,
    pub end_local: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAnalysisProviderParams {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub version: String,
    pub capabilities: Vec<TaskKind>,
    pub cost_cents_per_call: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderInfo {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub version: String,
    pub capabilities: Vec<TaskKind>,
    pub cost_cents_per_call: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub enabled: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAnalysisProviderResult {
    pub provider: AnalysisProviderInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAnalysisProvidersResult {
    pub providers: Vec<AnalysisProviderInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveAnalysisProviderParams {
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAnalysisProviderResult {
    pub provider_id: String,
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSettings {
    pub timezone: String,
    pub daily_budget_cents: u64,
    pub max_concurrency: u32,
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        Self {
            timezone: "UTC".to_string(),
            daily_budget_cents: 0,
            max_concurrency: 1,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAnalysisSettingsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_cents: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisPolicy {
    pub task_kind: TaskKind,
    pub enabled: bool,
    pub trigger: AnalysisTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<AnalysisWindow>>,
    #[serde(default)]
    pub provider_id: Option<String>,
    pub outbound_authorized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisPolicyListResult {
    pub policies: Vec<AnalysisPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAnalysisPolicyParams {
    pub task_kind: TaskKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisBatchParams {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisBatchByClassParams {
    pub task_kind: TaskKind,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchExcluded {
    pub asset_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchPreviewResult {
    pub task_kind: TaskKind,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default)]
    pub excluded: Vec<AnalysisBatchExcluded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchSubmitResult {
    pub job_id: String,
    pub task_kind: TaskKind,
    pub status: JobStatus,
    pub unit_count: u64,
    pub reused_count: u64,
    pub estimated_cost_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUnitError {
    pub reason: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchCounts {
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub waiting: u64,
    pub reused: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchUnitOutcome {
    pub asset_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<u64>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AnalysisUnitError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchJobResult {
    pub task_kind: TaskKind,
    pub counts: AnalysisBatchCounts,
    pub items: Vec<AnalysisBatchUnitOutcome>,
    pub items_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCoverageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageFraction {
    pub covered: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionCoverage {
    pub assets_with_suggestions: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisTaskCoverage {
    pub task_kind: TaskKind,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub waiting_assets: u64,
    pub failed_assets: u64,
    pub pending_assets: u64,
    #[serde(default)]
    pub waiting: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_units: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub running_units: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_derived_paused: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_task_disabled: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_outbound_not_authorized: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_provider_missing: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_provider_disabled: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_outside_schedule: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_budget: u64,
    pub units_total: u64,
    pub units_queued: u64,
    pub units_running: u64,
    pub units_succeeded: u64,
    pub units_failed: u64,
    pub units_unknown: u64,
    pub units_skipped: u64,
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticCoverageInterval {
    pub start_index: u32,
    pub end_index: u32,
    pub start_frame_key: String,
    pub end_frame_key: String,
    pub frame_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
    pub processed_segments: u64,
    pub applicable_segments: u64,
    pub frames_seen: Vec<String>,
    pub coverage_intervals: Vec<SemanticCoverageInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCoverageResult {
    pub total_active: u64,
    pub authoritative_descriptions: CoverageFraction,
    pub machine_suggestions: SuggestionCoverage,
    pub tasks: Vec<AnalysisTaskCoverage>,
    #[serde(default)]
    pub visual_partial_sequences: Vec<VisualPartialSequence>,
    #[serde(default)]
    pub ocr_partial_sequences: Vec<OcrPartialSequence>,
    #[serde(default)]
    pub semantic_partial_sequences: Vec<SemanticPartialSequence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisUsageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub cost_cents: u64,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageResult {
    pub day: String,
    pub timezone: String,
    pub daily_budget_cents: u64,
    pub spent_cents: u64,
    pub reserved_cents: u64,
    pub remaining_cents: u64,
    pub entries: Vec<AnalysisUsageEntry>,
}
