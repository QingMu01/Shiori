//! Method parameter and result DTOs for every Core API method.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ApiError, ErrorCode};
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
// session.capabilities (design §8.4, contract §8.46)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobViewScope {
    OwnOrLibraryVisible,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCancelScope {
    Own,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobScopeInfo {
    pub view: JobViewScope,
    pub cancel: JobCancelScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateSetLimits {
    pub max_sets: u32,
    pub min_capacity: u32,
    pub max_capacity: u32,
    pub default_capacity: u32,
    pub min_ttl_seconds: u64,
    pub max_ttl_seconds: u64,
    pub default_ttl_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCapabilities {
    pub is_admin: bool,
    pub principal: PrincipalRef,
    pub effective_tier: Option<CapabilityTier>,
    pub session: Option<SessionInfo>,
    pub library_id: String,
    pub allowed_methods: Vec<String>,
    pub job_scope: JobScopeInfo,
    pub candidate_sets: CandidateSetLimits,
    pub supported_asset_classes: Vec<AssetClass>,
    pub supported_preview_kinds: Vec<PreviewKind>,
    pub max_request_bytes: u64,
    pub max_response_bytes: u64,
    pub max_content_read_bytes: u64,
}

// ---------------------------------------------------------------------------
// Session candidate sets (design §8.4, contract §8.47)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSetOwnerKind {
    Session,
    Admin,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl CandidateSetOwnerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateSetOwnerKind::Session => "session",
            CandidateSetOwnerKind::Admin => "admin",
            CandidateSetOwnerKind::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for CandidateSetOwnerKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "session" => CandidateSetOwnerKind::Session,
            "admin" => CandidateSetOwnerKind::Admin,
            _ => CandidateSetOwnerKind::Unknown,
        })
    }
}

/// Resolution state of a candidate item against the current catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateItemState {
    Valid,
    VersionChanged,
    Trashed,
    Missing,
    FrameMissing,
    SequenceMissing,
    Unauthorized,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl CandidateItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            CandidateItemState::Valid => "valid",
            CandidateItemState::VersionChanged => "version_changed",
            CandidateItemState::Trashed => "trashed",
            CandidateItemState::Missing => "missing",
            CandidateItemState::FrameMissing => "frame_missing",
            CandidateItemState::SequenceMissing => "sequence_missing",
            CandidateItemState::Unauthorized => "unauthorized",
            CandidateItemState::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for CandidateItemState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "valid" => CandidateItemState::Valid,
            "version_changed" => CandidateItemState::VersionChanged,
            "trashed" => CandidateItemState::Trashed,
            "missing" => CandidateItemState::Missing,
            "frame_missing" => CandidateItemState::FrameMissing,
            "sequence_missing" => CandidateItemState::SequenceMissing,
            "unauthorized" => CandidateItemState::Unauthorized,
            _ => CandidateItemState::Unknown,
        })
    }
}

/// Reference captured when creating or updating a candidate set. The captured
/// version defaults to the asset's current version at capture time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRefInput {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
}

/// Reference to a candidate set item used as a `find_similar` reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateItemRef {
    pub candidate_set_id: String,
    pub index: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateItemView {
    pub index: u32,
    pub item_id: String,
    pub asset_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    pub metadata_revision: u64,
    pub available: bool,
    pub state: CandidateItemState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSetView {
    pub candidate_set_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub owner_kind: CandidateSetOwnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session_id: Option<String>,
    pub owner_principal: PrincipalRef,
    pub revision: u64,
    pub capacity: u32,
    pub count: u32,
    pub valid_count: u32,
    pub invalid_count: u32,
    pub created_at: String,
    pub updated_at: String,
    pub expires_at: String,
    pub items: Vec<CandidateItemView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSetSummary {
    pub candidate_set_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub owner_kind: CandidateSetOwnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session_id: Option<String>,
    pub owner_principal: PrincipalRef,
    pub revision: u64,
    pub capacity: u32,
    pub count: u32,
    pub valid_count: u32,
    pub invalid_count: u32,
    pub created_at: String,
    pub updated_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSetListResult {
    pub sets: Vec<CandidateSetSummary>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<CandidateRefInput>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesGetParams {
    pub candidate_set_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_assets: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_assets: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateUpdateMode {
    #[default]
    Replace,
    Append,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesUpdateParams {
    pub candidate_set_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<CandidateUpdateMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<CandidateRefInput>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesDeleteParams {
    pub candidate_set_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateDeleteResult {
    pub candidate_set_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesPreviewParams {
    pub candidate_set_id: String,
    pub index: u32,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidatesPreviewResult {
    pub candidate_set_id: String,
    pub index: u32,
    pub item_id: String,
    pub asset_id: String,
    /// Captured version used to render the preview.
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    pub state: CandidateItemState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub preview: PreviewManifest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateUpdateMetadataItem {
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MetadataUpdateMode>,
    pub patch: MetadataPatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatesUpdateMetadataParams {
    pub candidate_set_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    pub items: Vec<CandidateUpdateMetadataItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateUpdateMetadataItemResult {
    pub index: u32,
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: UpdateMetadataItemStatus,
    #[serde(default)]
    pub changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateUpdateMetadataResult {
    pub candidate_set_id: String,
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub items: Vec<CandidateUpdateMetadataItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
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

/// Self-service bootstrap on the data channel: any principal/adapter gets a
/// fresh read-only session with unlimited expiry without a manual token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenSessionParams {
    pub principal: PrincipalRef,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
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
    /// Export staging directories removed by this GC run; omitted when zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_export_staging: Option<u64>,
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
    #[serde(default)]
    pub stream_epoch: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsWatchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsWatchResult {
    pub events: Vec<Event>,
    pub next_seq: u64,
    pub latest_seq: u64,
    pub oldest_available_seq: u64,
    pub has_more: bool,
    pub gap: bool,
    pub stream_epoch: u64,
    pub timed_out: bool,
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
    /// Logical library placement path; omitted entries default to `/` for
    /// root imports or the upload session's target placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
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

/// Draft preview background and grid-column options from contract §8.8.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportPreviewOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<PreviewBackground>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    /// When `false`, validate items and create the draft without rendering
    /// draft preview PNGs. Defaults to `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_previews: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportPlanParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    pub manifest: ImportManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_options: Option<ImportPreviewOptions>,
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
    pub placement: Placement,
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

// ---------------------------------------------------------------------------
// assets.update_metadata
// ---------------------------------------------------------------------------

/// How a patch combines with the current authoritative values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataUpdateMode {
    #[default]
    Merge,
    /// Only fill fields whose current value is missing.
    FillMissing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateMetadataItem {
    pub asset_id: String,
    pub expected_metadata_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<MetadataUpdateMode>,
    pub patch: MetadataPatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateMetadataParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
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
    /// Present only in `fill_missing` mode: patch fields left untouched
    /// because they already had a value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateMetadataResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub items: Vec<UpdateMetadataItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

// ---------------------------------------------------------------------------
// assets.revert_metadata (reuses UpdateMetadataResult)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevertMetadataItem {
    pub asset_id: String,
    pub expected_metadata_revision: u64,
    pub to_revision: u64,
    /// Omitted to revert every descriptive field except `collections`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevertMetadataParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    pub items: Vec<RevertMetadataItem>,
}

// ---------------------------------------------------------------------------
// assets.review_metadata
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewMetadataItem {
    pub asset_id: String,
    pub expected_metadata_revision: u64,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewMetadataParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    pub items: Vec<ReviewMetadataItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewItemStatus {
    Reviewed,
    Unchanged,
    WouldReview,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewMetadataItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: ReviewItemStatus,
    /// Fields actually accepted, or that a `dry_run` would accept.
    #[serde(default)]
    pub fields: Vec<String>,
    /// Current revision; absent on failed items where it is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewMetadataResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub items: Vec<ReviewMetadataItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

// ---------------------------------------------------------------------------
// collections.list / collections.update
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionsListParams {
    /// Omitted lists every collection; unknown IDs are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionView {
    pub collection_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub revision: u64,
    /// Counts `active` members only.
    pub member_count: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionsListResult {
    pub collections: Vec<CollectionView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionOperationKind {
    Create,
    Rename,
    Delete,
    AddMembers,
    RemoveMembers,
}

/// One `collections.update` operation, discriminated by `op`. Serde cannot
/// combine an internally tagged enum with `deny_unknown_fields`, so the
/// manual `Deserialize` rejects keys foreign to the op before delegating to
/// the derived decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "op", rename_all = "snake_case")]
pub enum CollectionOperation {
    Create {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Rename {
        collection_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Delete {
        collection_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    AddMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
    RemoveMembers {
        collection_id: String,
        asset_ids: Vec<String>,
    },
}

impl CollectionOperation {
    /// The `op` tag without the payload, as echoed in each result item.
    pub fn kind(&self) -> CollectionOperationKind {
        match self {
            CollectionOperation::Create { .. } => CollectionOperationKind::Create,
            CollectionOperation::Rename { .. } => CollectionOperationKind::Rename,
            CollectionOperation::Delete { .. } => CollectionOperationKind::Delete,
            CollectionOperation::AddMembers { .. } => CollectionOperationKind::AddMembers,
            CollectionOperation::RemoveMembers { .. } => CollectionOperationKind::RemoveMembers,
        }
    }

    /// Keys accepted next to `op`; `None` for an unknown op.
    fn accepted_keys(op: &str) -> Option<&'static [&'static str]> {
        match op {
            "create" => Some(&["name", "description"]),
            "rename" => Some(&["collection_id", "expected_revision", "name", "description"]),
            "delete" => Some(&["collection_id", "expected_revision"]),
            "add_members" | "remove_members" => Some(&["collection_id", "asset_ids"]),
            _ => None,
        }
    }
}

impl Serialize for CollectionOperation {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        CollectionOperation::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for CollectionOperation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        reject_foreign_operation_keys(&value).map_err(serde::de::Error::custom)?;
        CollectionOperation::deserialize(value).map_err(serde::de::Error::custom)
    }
}

fn reject_foreign_operation_keys(value: &Value) -> Result<(), String> {
    let Some(operation) = value.as_object() else {
        return Err("collection operation must be an object".to_string());
    };
    let op = operation
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing field `op`".to_string())?;
    let accepted =
        CollectionOperation::accepted_keys(op).ok_or_else(|| format!("unknown variant `{op}`"))?;
    for key in operation.keys().filter(|key| key.as_str() != "op") {
        if !accepted.contains(&key.as_str()) {
            let expected = accepted
                .iter()
                .map(|key| format!("`{key}`"))
                .chain(std::iter::once("`op`".to_string()))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("unknown field `{key}`, expected one of {expected}"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionOperationStatus {
    Applied,
    Partial,
    Unchanged,
    WouldApply,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionMemberFailure {
    pub asset_id: String,
    pub error: ApiError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionOperationResult {
    pub index: u32,
    pub op: CollectionOperationKind,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub status: CollectionOperationStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<CollectionMemberFailure>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionsUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    pub operations: Vec<CollectionOperation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionsUpdateResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub status: BatchStatus,
    pub success_count: u32,
    pub failure_count: u32,
    pub operations: Vec<CollectionOperationResult>,
}

// ---------------------------------------------------------------------------
// assets.replace_content
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceContentParams {
    pub asset_id: String,
    pub expected_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_structure: Option<FrameStructureSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_frame_structure: Option<bool>,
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
    /// Only allowed on `assets.restore`: optional target placement override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleBatchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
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
    /// Resulting placement after a successful restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LifecycleBatchResult {
    pub dry_run: bool,
    pub items: Vec<LifecycleItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_changes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_digest: Option<String>,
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

// ---------------------------------------------------------------------------
// content.audition and timed media index (phase 5.2B)
// ---------------------------------------------------------------------------

pub const MAX_AUDITION_CLIP_MS: u64 = 30_000;
pub const DEFAULT_AUDITION_SAMPLE_RATE_HZ: u32 = 16_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentAuditionParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    pub start_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentAuditionResult {
    pub asset_id: String,
    pub version_id: String,
    pub track_id: String,
    pub format: String,
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub start_ms: u64,
    pub end_ms: u64,
    pub duration_ms: u64,
    pub mime: String,
    pub byte_length: u64,
    pub sha256: String,
    pub cache_key: String,
    pub processor: ProcessorRef,
    pub tools: Vec<TimedToolRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaIndexStageResult {
    pub stage: String,
    pub status: String,
    #[serde(default)]
    pub units: u32,
    #[serde(default)]
    pub frames: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ContentWarning>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaIndexCheckpointView {
    pub checkpoint_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end_ms: Option<u64>,
    pub status: String,
    #[serde(default)]
    pub cursor: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_digest: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaIndexStatusView {
    pub version_id: String,
    pub asset_id: String,
    pub status: String,
    pub source_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default)]
    pub statistics: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ContentWarning>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<TimedToolRef>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<MediaIndexCheckpointView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaIndexJobResult {
    pub asset_id: String,
    pub version_id: String,
    pub status: String,
    pub source_digest: String,
    pub tool_missing: bool,
    #[serde(default)]
    pub stages: Vec<MediaIndexStageResult>,
    #[serde(default)]
    pub statistics: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ContentWarning>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<MediaIndexCheckpointView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaIndexSubmitParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaIndexSubmitResult {
    pub job_id: String,
    pub asset_id: String,
    pub version_id: String,
    pub reused: bool,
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
    ExportAssets(ExportJobResult),
    SaveAs(SaveAsJobResult),
    MediaIndex(MediaIndexJobResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobHistoryEntry {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    #[serde(default)]
    pub detail: Value,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
    #[serde(default)]
    pub history: Vec<JobHistoryEntry>,
}

// ---------------------------------------------------------------------------
// jobs.cancel
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelJobParams {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCancelOutcome {
    Cancelled,
    CancelRequested,
    AlreadyCancelled,
    AlreadyTerminal,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl JobCancelOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            JobCancelOutcome::Cancelled => "cancelled",
            JobCancelOutcome::CancelRequested => "cancel_requested",
            JobCancelOutcome::AlreadyCancelled => "already_cancelled",
            JobCancelOutcome::AlreadyTerminal => "already_terminal",
            JobCancelOutcome::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for JobCancelOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "cancelled" => JobCancelOutcome::Cancelled,
            "cancel_requested" => JobCancelOutcome::CancelRequested,
            "already_cancelled" => JobCancelOutcome::AlreadyCancelled,
            "already_terminal" => JobCancelOutcome::AlreadyTerminal,
            _ => JobCancelOutcome::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedJobOutput {
    pub kind: String,
    pub id: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobCancelResult {
    pub job_id: String,
    pub kind: JobKind,
    pub previous_status: JobStatus,
    pub status: JobStatus,
    pub cancel_outcome: JobCancelOutcome,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub published_outputs: Vec<PublishedJobOutput>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// jobs.list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobsListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<JobKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `JobView` without `result`/`error`; fetch those with `jobs.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSummary {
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
    pub owner: JobOwner,
    pub library_visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsListResult {
    pub jobs: Vec<JobSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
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
    Transcription,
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
            TaskKind::Transcription => "transcription",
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
            "transcription" => TaskKind::Transcription,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisProviderDeployment {
    #[default]
    External,
    Local,
    Hybrid,
}

impl AnalysisProviderDeployment {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisProviderDeployment::External => "external",
            AnalysisProviderDeployment::Local => "local",
            AnalysisProviderDeployment::Hybrid => "hybrid",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == AnalysisProviderDeployment::External
    }
}

fn is_false(value: &bool) -> bool {
    !*value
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
    #[serde(
        default,
        skip_serializing_if = "AnalysisProviderDeployment::is_default"
    )]
    pub deployment: AnalysisProviderDeployment,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_capabilities: Vec<TaskKind>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared_image_text_space: bool,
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
    #[serde(
        default,
        skip_serializing_if = "AnalysisProviderDeployment::is_default"
    )]
    pub deployment: AnalysisProviderDeployment,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_capabilities: Vec<TaskKind>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared_image_text_space: bool,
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
    /// Mutually exclusive with `asset_ids` and `collection_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<AssetClass>,
    /// Mutually exclusive with `asset_ids` and `asset_class`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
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
    /// Restricts the scope to the collection's active members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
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
    pub authoritative_tags: CoverageFraction,
    pub machine_suggestions: SuggestionCoverage,
    /// Echoes the requested collection scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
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
    #[serde(default = "default_true")]
    pub external: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageProviderSummary {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub external_calls: u64,
    pub local_calls: u64,
    pub external_spent_cents: u64,
    pub local_spent_cents: u64,
    pub reserved_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageResult {
    pub day: String,
    pub timezone: String,
    pub daily_budget_cents: u64,
    pub spent_cents: u64,
    pub reserved_cents: u64,
    pub remaining_cents: u64,
    #[serde(default)]
    pub external_calls: u64,
    #[serde(default)]
    pub external_spent_cents: u64,
    #[serde(default)]
    pub local_calls: u64,
    #[serde(default)]
    pub local_spent_cents: u64,
    #[serde(default)]
    pub providers: Vec<AnalysisUsageProviderSummary>,
    pub entries: Vec<AnalysisUsageEntry>,
}

// ---------------------------------------------------------------------------
// Analysis index heads, switching and comparison (design §10, contract §8.51+)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisTaskLocality {
    Local,
    External,
}

impl AnalysisTaskLocality {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisTaskLocality::Local => "local",
            AnalysisTaskLocality::External => "external",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchTarget {
    pub task_kind: TaskKind,
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchParams {
    pub targets: Vec<AnalysisSwitchTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<AssetClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchTargetPreview {
    pub task_kind: TaskKind,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_generation: Option<u32>,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default)]
    pub excluded: Vec<AnalysisBatchExcluded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchSummary {
    pub targets: u64,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchPreviewResult {
    pub targets: Vec<AnalysisSwitchTargetPreview>,
    pub summary: AnalysisSwitchSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchTargetSubmit {
    pub task_kind: TaskKind,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    pub submit: AnalysisBatchSubmitResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchSubmitResult {
    pub targets: Vec<AnalysisSwitchTargetSubmit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadTarget {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub generation: u32,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_job_id: Option<String>,
    pub activated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadView {
    pub task_kind: TaskKind,
    pub active: IndexHeadTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<IndexHeadTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchActivateParams {
    pub task_kind: TaskKind,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_partial: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchRollbackParams {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchRollbackResult {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    pub fallback_to_policy: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisIndexStatusParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<TaskKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexBuildJobView {
    pub job_id: String,
    pub status: JobStatus,
    pub progress: JobProgress,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceCoverage {
    pub total_active: u64,
    pub applicable_assets: u64,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub pending_assets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadStatusView {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_job: Option<IndexBuildJobView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<IndexSpaceCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_coverage: Option<IndexSpaceCoverage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceTaskCoverage {
    pub task_kind: TaskKind,
    pub total_active: u64,
    pub applicable_assets: u64,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub pending_assets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceUsage {
    pub total_calls: u64,
    pub succeeded_calls: u64,
    pub failed_calls: u64,
    pub unknown_calls: u64,
    pub reserved_calls: u64,
    pub cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
    pub external_cost_cents: u64,
    pub local_cost_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceView {
    pub space_id: String,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub tasks: Vec<TaskKind>,
    pub shared_image_text_space: bool,
    pub dimensions: Vec<u32>,
    pub dimension_consistent: bool,
    pub active: bool,
    pub previous: bool,
    pub coverage: Vec<IndexSpaceTaskCoverage>,
    pub usage: IndexSpaceUsage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexUsageToday {
    pub day: String,
    pub external_calls: u64,
    pub external_spent_cents: u64,
    pub local_calls: u64,
    pub local_spent_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisIndexStatusResult {
    pub heads: Vec<IndexHeadStatusView>,
    pub spaces: Vec<IndexSpaceView>,
    pub usage_today: IndexUsageToday,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCapabilitiesParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderTaskCapability {
    pub task_kind: TaskKind,
    pub locality: AnalysisTaskLocality,
    pub requires_outbound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default)]
    pub dimensions: Vec<u32>,
    pub dimension_consistent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderCapabilityView {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub model_version: String,
    pub enabled: bool,
    pub deployment: AnalysisProviderDeployment,
    pub local_capabilities: Vec<TaskKind>,
    pub shared_image_text_space: bool,
    pub capabilities: Vec<TaskKind>,
    pub tasks: Vec<AnalysisProviderTaskCapability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisActiveTaskView {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_head_generation: Option<u32>,
    pub provider_state: String,
    pub local: bool,
    pub requires_outbound: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisTaskCoverageSummary {
    pub task_kind: TaskKind,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub waiting_assets: u64,
    pub failed_assets: u64,
    pub pending_assets: u64,
    pub total_active: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCapabilitiesSummary {
    pub total_active: u64,
    pub semantic_indexed: u64,
    pub text_vector_indexed: u64,
    pub visual_vector_indexed: u64,
    pub task_coverage: Vec<AnalysisTaskCoverageSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCapabilitiesResult {
    pub providers: Vec<AnalysisProviderCapabilityView>,
    pub active_heads: Vec<IndexHeadView>,
    pub tasks: Vec<AnalysisActiveTaskView>,
    pub summary: AnalysisCapabilitiesSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisHeadSelector {
    Active,
    Previous,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<AnalysisHeadSelector>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareSample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub query: String,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub must_exclude_asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_result: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareParams {
    pub task_kind: TaskKind,
    pub from: AnalysisCompareSelector,
    pub to: AnalysisCompareSelector,
    pub samples: Vec<AnalysisCompareSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCompareSpaceInfo {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareQueryResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub query: String,
    pub result_asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_result_correct: Option<bool>,
    pub hard_constraint_violations: u64,
    pub provider_calls: u64,
    pub cost_cents: u64,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareMetrics {
    pub queries: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result_accuracy: f64,
    pub hard_constraint_violations: u64,
    pub provider_calls: u64,
    pub cost_cents: u64,
    pub per_query: Vec<AnalysisCompareQueryResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result_accuracy: f64,
    pub hard_constraint_violations: i64,
    pub provider_calls: i64,
    pub cost_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisIndexCompareResult {
    pub task_kind: TaskKind,
    pub from: AnalysisCompareSpaceInfo,
    pub to: AnalysisCompareSpaceInfo,
    pub sample_hash: String,
    pub k: u32,
    pub from_metrics: AnalysisCompareMetrics,
    pub to_metrics: AnalysisCompareMetrics,
    pub delta: AnalysisCompareDelta,
    #[serde(default)]
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Admin: field policy, tag promotion, controlled terms and audit read
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldPolicyMode {
    Open,
    Restricted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldPolicy {
    pub field: String,
    pub mode: FieldPolicyMode,
    /// Core only accepts `ai` and `human`; empty for `open`.
    pub allowed_kinds: Vec<FieldSourceKind>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldPolicyListResult {
    pub policies: Vec<FieldPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetFieldPolicyParams {
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldPolicySetParams {
    pub field: String,
    pub mode: FieldPolicyMode,
    /// Omit to set an empty list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_kinds: Option<Vec<FieldSourceKind>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagPromotionPolicy {
    pub enabled: bool,
    pub min_confidence: f64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagPromotionSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f64>,
}

/// Record of one automatic tag promotion. `batch_key` is the analysis
/// job id, or `auto` for promotions without a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagPromotion {
    pub promotion_id: u64,
    pub batch_key: String,
    pub asset_id: String,
    pub version_id: String,
    pub from_revision: u64,
    pub to_revision: u64,
    pub tags: Vec<String>,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagPromotionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagPromotionListResult {
    pub promotions: Vec<TagPromotion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagPromotionRevertParams {
    pub batch_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagPromotionRevertItemStatus {
    Reverted,
    Unchanged,
    WouldRevert,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagPromotionRevertItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: TagPromotionRevertItemStatus,
    #[serde(default)]
    pub removed_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagPromotionRevertResult {
    pub batch_key: String,
    pub dry_run: bool,
    pub items: Vec<TagPromotionRevertItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlledTerm {
    pub canonical: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlledTermsListResult {
    pub terms: Vec<ControlledTerm>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlledTermSetParams {
    pub canonical: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlledTermSetResult {
    pub term: ControlledTerm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditPrincipal {
    pub kind: ActorKind,
    pub id: String,
}

/// Outcome recorded for an audited command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Ok,
    Error,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl AuditOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            AuditOutcome::Ok => "ok",
            AuditOutcome::Error => "error",
            AuditOutcome::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for AuditOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "ok" => AuditOutcome::Ok,
            "error" => AuditOutcome::Error,
            _ => AuditOutcome::Unknown,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditReadParams {
    /// Starts from the oldest record when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Matches the `asset:<id>` resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<AuditOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEventView {
    pub seq: u64,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<AuditPrincipal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    pub result: AuditOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    /// The command's own diff summary; shape depends on the command.
    #[serde(default)]
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditReadResult {
    pub events: Vec<AuditEventView>,
    pub next_seq: u64,
    pub has_more: bool,
}

// ---------------------------------------------------------------------------
// assets.frame_structure.detect
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStructureCandidateSource {
    AtlasDescription,
    Detected,
    Single,
}

pub type DetectCandidateSourceKind = FrameStructureCandidateSource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectFrameStructureParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectFrameStructureCandidate {
    pub candidate_id: String,
    pub source_kind: FrameStructureCandidateSource,
    pub label: String,
    pub confidence: f64,
    pub frame_structure: FrameStructureSpec,
    pub frame_structure_summary: FrameStructureSummary,
    pub warnings: Vec<ImportWarning>,
}

pub type DetectedFrameStructureCandidate = DetectFrameStructureCandidate;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectFrameStructureResult {
    pub source: String,
    pub source_width: u32,
    pub source_height: u32,
    pub source_sha256: String,
    pub candidates: Vec<DetectFrameStructureCandidate>,
}

// ---------------------------------------------------------------------------
// assets.set_frame_structure
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFrameStructureParams {
    pub asset_id: String,
    pub expected_version: String,
    pub frame_structure: FrameStructureSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetFrameStructureStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    WouldUnchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureFrameChange {
    pub frame_key: String,
    #[serde(default)]
    pub fields: Vec<String>,
}

pub type FrameDiffEntry = FrameStructureFrameChange;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureSequenceChange {
    pub name: String,
    #[serde(default)]
    pub fields: Vec<String>,
}

pub type SequenceDiffEntry = FrameStructureSequenceChange;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureDiff {
    pub changed: bool,
    pub mode_changed: bool,
    pub grid_changed: bool,
    #[serde(default)]
    pub frame_keys_added: Vec<String>,
    #[serde(default)]
    pub frame_keys_removed: Vec<String>,
    #[serde(default)]
    pub frames_changed: Vec<FrameStructureFrameChange>,
    pub frames_reordered: bool,
    #[serde(default)]
    pub sequences_added: Vec<String>,
    #[serde(default)]
    pub sequences_removed: Vec<String>,
    #[serde(default)]
    pub sequences_changed: Vec<FrameStructureSequenceChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetFrameStructureResult {
    pub asset_id: String,
    pub dry_run: bool,
    pub applied: bool,
    pub changed: bool,
    pub status: SetFrameStructureStatus,
    pub previous_version_id: String,
    pub current_version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlannedVersion>,
    pub diff: FrameStructureDiff,
    #[serde(default)]
    pub warnings: Vec<ImportWarning>,
}

// ---------------------------------------------------------------------------
// assets.move
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveAssetItem {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_placement: Option<Placement>,
    pub placement: Placement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveAssetsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    pub items: Vec<MoveAssetItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveAssetItemStatus {
    Moved,
    WouldMove,
    Unchanged,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveAssetItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub changed: bool,
    pub status: MoveAssetItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveAssetsResult {
    pub dry_run: bool,
    pub items: Vec<MoveAssetItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

// ---------------------------------------------------------------------------
// assets.restore_version
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreVersionParams {
    pub asset_id: String,
    pub expected_version: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreVersionStatus {
    Restored,
    WouldRestore,
    Unchanged,
    WouldUnchanged,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreVersionResult {
    pub asset_id: String,
    pub dry_run: bool,
    pub applied: bool,
    pub changed: bool,
    pub status: RestoreVersionStatus,
    pub previous_version_id: String,
    pub current_version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlannedVersion>,
    pub restored_from_version_id: String,
    #[serde(default)]
    pub warnings: Vec<ImportWarning>,
}

// ---------------------------------------------------------------------------
// admin.upload_session.*
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadSessionStatus {
    Open,
    Sealed,
    Consumed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadFileInfo {
    pub path: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSessionInfo {
    pub upload_id: String,
    /// Data session binding; omitted for admin-owned upload sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub target_placement: Placement,
    pub status: UploadSessionStatus,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<String>,
    #[serde(default)]
    pub files: Vec<UploadFileInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUploadSessionParams {
    /// Omitted or null creates an admin-owned upload session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

pub type CreateUploadSessionResult = UploadSessionInfo;
pub type UploadSessionCreateParams = CreateUploadSessionParams;
pub type UploadSessionCreateResult = CreateUploadSessionResult;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListUploadSessionsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<UploadSessionStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListUploadSessionsResult {
    pub sessions: Vec<UploadSessionInfo>,
}

pub type UploadSessionListParams = ListUploadSessionsParams;
pub type UploadSessionListResult = ListUploadSessionsResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadPutParams {
    pub upload_id: String,
    pub path: String,
    pub offset: u64,
    pub data_base64: String,
}

pub type PutUploadFileParams = UploadPutParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadPutResult {
    pub upload_id: String,
    pub path: String,
    pub size_bytes: u64,
    pub received_offset: u64,
}

pub type UploadSessionPutParams = UploadPutParams;
pub type UploadSessionPutResult = UploadPutResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadSealParams {
    pub upload_id: String,
}

pub type SealUploadSessionParams = UploadSealParams;
pub type UploadSessionSealParams = UploadSealParams;
pub type UploadSealResult = UploadSessionInfo;
pub type UploadSessionSealResult = UploadSessionInfo;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadCancelParams {
    pub upload_id: String,
}

pub type CancelUploadSessionParams = UploadCancelParams;
pub type UploadSessionCancelParams = UploadCancelParams;
pub type UploadCancelResult = UploadSessionInfo;
pub type UploadSessionCancelResult = UploadSessionInfo;

// ---------------------------------------------------------------------------
// admin.retention.*
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    pub trash_retention_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRetentionPolicyParams {
    pub trash_retention_seconds: u64,
}

pub type SetRetentionParams = SetRetentionPolicyParams;
pub type RetentionSetParams = SetRetentionPolicyParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurgeRetentionItem {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<String>,
}

pub type PurgeItemRequest = PurgeRetentionItem;
pub type RetentionPurgeItem = PurgeRetentionItem;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurgeRetentionParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    pub items: Vec<PurgeRetentionItem>,
}

pub type PurgeBatchParams = PurgeRetentionParams;
pub type RetentionPurgeParams = PurgeRetentionParams;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeItemStatus {
    Purged,
    WouldPurge,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurgeItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub changed: bool,
    pub status: PurgeItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleInfo>,
}

pub type RetentionPurgeItemResult = PurgeItemResult;
pub type PurgeItem = PurgeItemResult;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurgeBatchResult {
    pub dry_run: bool,
    pub items: Vec<PurgeItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub status: BatchStatus,
}

pub type RetentionPurgeResult = PurgeBatchResult;
pub type RetentionPurgeBatchResult = PurgeBatchResult;

// ---------------------------------------------------------------------------
// admin.trash.list
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrashListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashListItem {
    pub asset_id: String,
    pub version_id: String,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub trashed_at: String,
    pub purge_after: String,
    pub placement: Placement,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashListResult {
    pub items: Vec<TrashListItem>,
    pub total: u64,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

// ---------------------------------------------------------------------------
// Approvals: approval.request and admin.approval.* (contract §8.41)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Revoked,
    Consumed,
}

impl ApprovalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Expired => "expired",
            ApprovalStatus::Revoked => "revoked",
            ApprovalStatus::Consumed => "consumed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approve,
    Deny,
}

impl ApprovalDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalDecision::Approve => "approve",
            ApprovalDecision::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRequesterKind {
    Ai,
    Human,
    Admin,
}

impl ApprovalRequesterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalRequesterKind::Ai => "ai",
            ApprovalRequesterKind::Human => "human",
            ApprovalRequesterKind::Admin => "admin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequester {
    pub kind: ApprovalRequesterKind,
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalPolicy {
    pub bulk_delete_threshold: u32,
    pub approval_ttl_seconds: u64,
    pub restricted_field_approval: bool,
    pub max_pending_per_session: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalPolicySetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bulk_delete_threshold: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restricted_field_approval: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pending_per_session: Option<u32>,
}

pub type SetApprovalPolicyParams = ApprovalPolicySetParams;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequestParams {
    pub action: String,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalView {
    pub approval_id: String,
    pub action: String,
    pub status: ApprovalStatus,
    pub requester: ApprovalRequester,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    pub params: Value,
    pub payload_digest: String,
    pub preview_digest: String,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_error: Option<ApiError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalSummary {
    pub approval_id: String,
    pub action: String,
    pub status: ApprovalStatus,
    pub requester: ApprovalRequester,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    pub payload_digest: String,
    pub preview_digest: String,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<String>,
}

impl From<&ApprovalView> for ApprovalSummary {
    fn from(view: &ApprovalView) -> Self {
        Self {
            approval_id: view.approval_id.clone(),
            action: view.action.clone(),
            status: view.status,
            requester: view.requester.clone(),
            target_session_id: view.target_session_id.clone(),
            payload_digest: view.payload_digest.clone(),
            preview_digest: view.preview_digest.clone(),
            created_at: view.created_at.clone(),
            expires_at: view.expires_at.clone(),
            decided_at: view.decided_at.clone(),
            decided_by: view.decided_by.clone(),
            decision_reason: view.decision_reason.clone(),
            executed_at: view.executed_at.clone(),
            revoked_at: view.revoked_at.clone(),
            revoked_reason: view.revoked_reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ApprovalStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalListResult {
    pub approvals: Vec<ApprovalSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalGetParams {
    pub approval_id: String,
}

pub type GetApprovalParams = ApprovalGetParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecideParams {
    pub approval_id: String,
    pub decision: ApprovalDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalExecuteParams {
    pub approval_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalExecuteResult {
    pub approval_id: String,
    pub action: String,
    pub status: ApprovalStatus,
    pub executed_at: String,
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRevokeParams {
    pub approval_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Controlled export and deliveries: assets.export, deliveries.list/get
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMode {
    Frames,
    SourceFiles,
    TimedFrames,
}

impl ExportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportMode::Frames => "frames",
            ExportMode::SourceFiles => "source_files",
            ExportMode::TimedFrames => "timed_frames",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Png,
}

impl ExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportFormat::Png => "png",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionScope {
    Sequence,
    Frames,
    All,
    Timed,
}

impl SelectionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            SelectionScope::Sequence => "sequence",
            SelectionScope::Frames => "frames",
            SelectionScope::All => "all",
            SelectionScope::Timed => "timed",
        }
    }
}

pub type ExportSelectionScope = SelectionScope;
pub type SaveAsSelectionScope = SelectionScope;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SelectionScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_keys: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ExportMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<ExportSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed: Option<TimedSamplingSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportItemRequest {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportParams {
    /// Existing absolute destination directory outside the library/runtime.
    pub target_dir: String,
    /// Optional new relative subdirectory under `target_dir`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<ExportSpec>,
    pub items: Vec<ExportItemRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSubmitItem {
    pub index: u32,
    pub asset_id: String,
    pub version_id: String,
    pub asset_class: AssetClass,
    pub output_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSubmitResult {
    pub job_id: String,
    pub delivery_id: String,
    pub status: JobStatus,
    pub target_path: String,
    pub processor: ProcessorRef,
    pub items: Vec<ExportSubmitItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportItemStatus {
    Succeeded,
    Failed,
}

impl ExportItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ExportItemStatus::Succeeded => "succeeded",
            ExportItemStatus::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportJobItemResult {
    pub index: u32,
    pub asset_id: String,
    pub version_id: String,
    pub ok: bool,
    pub status: ExportItemStatus,
    pub output_count: u32,
    pub output_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportJobResult {
    pub delivery_id: String,
    pub target_path: String,
    pub manifest_sha256: String,
    pub manifest_size_bytes: u64,
    pub items: Vec<ExportJobItemResult>,
    pub success_count: u32,
    pub failure_count: u32,
    pub aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Queued,
    Running,
    Delivered,
    Failed,
}

impl DeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryStatus::Queued => "queued",
            DeliveryStatus::Running => "running",
            DeliveryStatus::Delivered => "delivered",
            DeliveryStatus::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliverySummary {
    pub delivery_id: String,
    pub job_id: String,
    pub status: DeliveryStatus,
    pub target_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_size_bytes: Option<u64>,
    pub processor: ProcessorRef,
    pub item_count: u32,
    pub output_count: u64,
    pub total_bytes: u64,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveriesListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<DeliveryStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveriesListResult {
    pub deliveries: Vec<DeliverySummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveriesGetParams {
    pub delivery_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_manifest: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryView {
    pub delivery: DeliverySummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_json: Option<String>,
}

// ---------------------------------------------------------------------------
// Save as new asset: assets.save_as
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAsTiming {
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
pub struct SaveAsSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SelectionScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<SaveAsTiming>,
    /// Timed sampling specification; required when `scope = "timed"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed: Option<TimedSamplingSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAsParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SaveAsSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_item_index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveAsSubmitResult {
    pub job_id: String,
    pub status: JobStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveAsJobResult {
    pub asset_id: String,
    pub version_id: String,
    pub asset_class: AssetClass,
    pub source_asset_id: String,
    pub source_version_id: String,
    pub frame_count: u32,
    pub file_count: u32,
    pub created_blob_count: u32,
    pub total_bytes: u64,
}

// ---------------------------------------------------------------------------
// ExportManifest v1 (contract §9.4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifest {
    pub schema: String,
    pub items: Vec<ExportManifestItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifestItem {
    pub index: u32,
    pub source: ExportManifestSource,
    pub source_files: Vec<ExportManifestSourceFile>,
    pub frame_map: ExportManifestFrameMap,
    pub sequences: Vec<ExportManifestSequence>,
    pub processor: ExportManifestProcessor,
    /// Format/parser identity of the exported version when a content profile
    /// is available. Omitted for legacy PNG frame packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_format: Option<ExportSourceFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_frames: Option<ExportManifestTimedFrames>,
    pub outputs: Vec<ExportManifestOutput>,
}

/// Timed-media sampling details for a `timed_frames` export item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifestTimedFrames {
    pub track_id: String,
    pub time_base: Rational,
    pub spec: TimedSamplingSpec,
    pub plan: TimedSamplingPlan,
    pub frames: Vec<ExportManifestTimedFrame>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifestTimedFrame {
    pub index: u32,
    pub frame_key: String,
    pub target_time: Rational,
    pub target_time_ms: f64,
    pub source_pts_ticks: i64,
    pub source_pts_time_base: Rational,
    pub decode_index: u32,
    pub source_frame_key: String,
    pub display_size: Size,
    pub pixel_sha256: String,
}

/// Format and parser identity recorded in a package export manifest item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSourceFormat {
    pub format_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub parser_id: String,
    pub parser_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestSource {
    pub asset_id: String,
    pub version_id: String,
    pub version_number: u32,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_sequence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestSourceFile {
    pub role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
    pub name: String,
    pub mime: String,
    pub blob_sha256: String,
    pub size_bytes: u64,
    pub source_width: u32,
    pub source_height: u32,
    /// Package-relative path used by package (`source_files`) exports of
    /// non-PNG/multi-file packages. Omitted by legacy PNG exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestFrameMap {
    pub mode: FrameStructureMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<GridSpec>,
    pub frames: Vec<ExportManifestFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestFrame {
    pub key: String,
    pub index: u32,
    pub source_file: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub source_file_ordinal: u32,
    pub source_rect: Rect,
    pub display_size: Size,
    pub empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trim: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Point>,
    pub pixel_sha256: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifestSequence {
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
    pub playback: Vec<ExportManifestPlayback>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportManifestPlayback {
    pub position: u32,
    pub frame_key: String,
    pub frame_index: u32,
    pub empty: bool,
    pub time_ms: f64,
    pub duration_ms: f64,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestProcessor {
    pub id: String,
    pub version: String,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ExportToolRef>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportToolRef {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportManifestOutput {
    pub index: u32,
    pub path: String,
    pub mime: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<ExportOutputSourceFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportOutputSourceFile {
    pub role: FileRole,
    #[serde(default, skip_serializing_if = "crate::model::is_zero_u32")]
    pub ordinal: u32,
}

// ---------------------------------------------------------------------------
// Backup, restore and diagnostics (contract §8.42–§8.44)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupCreateParams {
    pub destination: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub backup_id: String,
    pub path: String,
    pub created_at: String,
    pub library_id: String,
    pub library_schema_version: u32,
    pub snapshot_sha256: String,
    pub catalog_sha256: String,
    pub library_meta_sha256: String,
    pub blob_count: u64,
    pub blob_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupIssue {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupVerifyParams {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupVerifyResult {
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_count: Option<u64>,
    pub issues: Vec<BackupIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupRestoreParams {
    pub backup_path: String,
    pub target_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_snapshot_sha256: Option<String>,
}

pub type RestoreLibraryParams = BackupRestoreParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreResult {
    pub library_id: String,
    pub library_path: String,
    pub library_schema_version: u32,
    pub backup_id: String,
    pub snapshot_sha256: String,
    pub blobs_verified: u64,
    pub sessions_revoked: u64,
    pub derived_cleared: bool,
    pub rebuild_required: bool,
    pub requires_session_reissue: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebuildIndexScope {
    All,
    Search,
}

impl RebuildIndexScope {
    pub fn as_str(self) -> &'static str {
        match self {
            RebuildIndexScope::All => "all",
            RebuildIndexScope::Search => "search",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebuildIndexParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<RebuildIndexScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildIndexResult {
    pub scope: String,
    pub cleared_search_documents: u64,
    pub cleared_derived_outputs: u64,
    pub cleared_outbox_entries: u64,
    pub removed_preview_files: u64,
    pub cleared_analysis_units: u64,
    pub cleared_analysis_results: u64,
    pub cleared_analysis_vectors: u64,
    pub scheduled_version_stats: u64,
    pub scheduled_previews: u64,
    pub search_documents_reconcile: bool,
    pub index_generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnoseJobsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_after_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseServer {
    pub server_version: String,
    pub library_id: String,
    pub library_schema_version: u32,
    pub started_at: String,
    pub derived_paused: bool,
    pub index_paused: bool,
    pub index_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseQueue {
    pub kind: String,
    pub status: String,
    pub count: u32,
    pub oldest_age_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseOutbox {
    pub pending: u64,
    pub oldest_age_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseReconcile {
    pub search_documents_reconcile: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseItem {
    pub job_id: String,
    pub kind: String,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub age_seconds: u64,
    pub stale: bool,
    pub attempts: u32,
    pub pending_items: u32,
    pub progress: JobProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseFinding {
    pub code: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseResult {
    pub server: JobDiagnoseServer,
    pub queues: Vec<JobDiagnoseQueue>,
    pub outbox: JobDiagnoseOutbox,
    pub reconcile: JobDiagnoseReconcile,
    pub registered_kinds: Vec<String>,
    pub jobs_truncated: bool,
    pub jobs: Vec<JobDiagnoseItem>,
    pub findings: Vec<JobDiagnoseFinding>,
}

// ---------------------------------------------------------------------------
// Rights facts and independent access control (contract §8.56+)
// ---------------------------------------------------------------------------

/// Authoritative rights facts attached to an asset. Each field is stored as
/// an explicit known value or an explicit unknown value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsField {
    SourceCredential,
    LicenseScope,
    ValidFrom,
    ValidUntil,
    ResponsibleParty,
    ReviewStatus,
    Note,
}

impl RightsField {
    pub const ALL: [RightsField; 7] = [
        RightsField::SourceCredential,
        RightsField::LicenseScope,
        RightsField::ValidFrom,
        RightsField::ValidUntil,
        RightsField::ResponsibleParty,
        RightsField::ReviewStatus,
        RightsField::Note,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RightsField::SourceCredential => "source_credential",
            RightsField::LicenseScope => "license_scope",
            RightsField::ValidFrom => "valid_from",
            RightsField::ValidUntil => "valid_until",
            RightsField::ResponsibleParty => "responsible_party",
            RightsField::ReviewStatus => "review_status",
            RightsField::Note => "note",
        }
    }

    pub fn parse_text(text: &str) -> Option<Self> {
        match text {
            "source_credential" => Some(RightsField::SourceCredential),
            "license_scope" => Some(RightsField::LicenseScope),
            "valid_from" => Some(RightsField::ValidFrom),
            "valid_until" => Some(RightsField::ValidUntil),
            "responsible_party" => Some(RightsField::ResponsibleParty),
            "review_status" => Some(RightsField::ReviewStatus),
            "note" => Some(RightsField::Note),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsStatus {
    Valid,
    Expired,
    Unknown,
}

impl RightsStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RightsStatus::Valid => "valid",
            RightsStatus::Expired => "expired",
            RightsStatus::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsReviewStatus {
    Unknown,
    Unreviewed,
    Accepted,
    Rejected,
}

impl RightsReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RightsReviewStatus::Unknown => "unknown",
            RightsReviewStatus::Unreviewed => "unreviewed",
            RightsReviewStatus::Accepted => "accepted",
            RightsReviewStatus::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsFieldValue {
    pub known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsSource {
    pub kind: FieldSourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_kind: Option<PrincipalKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    pub written_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsFieldChange {
    pub field: String,
    pub before: RightsFieldValue,
    pub after: RightsFieldValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsHistoryEntry {
    pub revision: u64,
    pub at: String,
    pub source: RightsSource,
    #[serde(default)]
    pub changes: Vec<RightsFieldChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsView {
    pub asset_id: String,
    pub revision: u64,
    pub status: RightsStatus,
    #[serde(default)]
    pub fields: BTreeMap<String, RightsFieldValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_sources: BTreeMap<String, RightsSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<RightsHistoryEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RightsGetParams {
    pub asset_id: String,
    /// Omitted returns every field readable by the caller; an unreadable
    /// explicitly requested field returns `out_of_scope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<RightsField>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_history: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsGetParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_history: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RightsFieldUpdate {
    pub known: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsReviseParams {
    pub asset_id: String,
    pub expected_revision: u64,
    pub updates: BTreeMap<String, RightsFieldUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsBackfillItem {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub updates: BTreeMap<String, RightsFieldUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsBackfillParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    pub items: Vec<AdminRightsBackfillItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightsBackfillItemStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    WouldUnchanged,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminRightsBackfillItemResult {
    pub asset_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub applied: bool,
    pub status: RightsBackfillItemStatus,
    #[serde(default)]
    pub changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights: Option<RightsView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminRightsBackfillResult {
    pub dry_run: bool,
    #[serde(default)]
    pub atomic: bool,
    pub batch_id: String,
    pub status: BatchStatus,
    pub success_count: u32,
    pub failure_count: u32,
    pub items: Vec<AdminRightsBackfillItemResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRightsRevertParams {
    pub asset_id: String,
    pub expected_revision: u64,
    pub to_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<RightsField>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Independent access rules: admin.access.rule.*
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessEffect {
    Allow,
    Deny,
}

impl AccessEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessEffect::Allow => "allow",
            AccessEffect::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessResourceScope {
    All,
    AssetIds,
    PlacementPrefix,
}

impl AccessResourceScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessResourceScope::All => "all",
            AccessResourceScope::AssetIds => "asset_ids",
            AccessResourceScope::PlacementPrefix => "placement_prefix",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessFieldScope {
    All,
    Names,
}

impl AccessFieldScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessFieldScope::All => "all",
            AccessFieldScope::Names => "names",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessCollectionScope {
    All,
    Ids,
}

impl AccessCollectionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessCollectionScope::All => "all",
            AccessCollectionScope::Ids => "ids",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleView {
    pub rule_id: String,
    pub principal_kind: PrincipalKind,
    pub principal_id: String,
    pub effect: AccessEffect,
    pub resource_scope: AccessResourceScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_prefix: Option<String>,
    pub field_scope: AccessFieldScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    pub collection_scope: AccessCollectionScope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collection_ids: Vec<String>,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub updated_by: ActorRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleGetParams {
    pub rule_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_kind: Option<PrincipalKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleListResult {
    pub rules: Vec<AccessRuleView>,
    pub access_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleSetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub principal_kind: PrincipalKind,
    pub principal_id: String,
    pub effect: AccessEffect,
    pub resource_scope: AccessResourceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_prefix: Option<String>,
    pub field_scope: AccessFieldScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    pub collection_scope: AccessCollectionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleSetResult {
    pub rule: AccessRuleView,
    pub created: bool,
    pub access_generation: u64,
    pub index_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRuleDeleteParams {
    pub rule_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessRuleDeleteResult {
    pub rule_id: String,
    pub deleted: bool,
    pub access_generation: u64,
    pub index_generation: u64,
}

// ---------------------------------------------------------------------------
// Multi-library transfer: admin.transfer.* (design §16, contract §8.65)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferPreflightParams {
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_placement: Option<Placement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferBlocker {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferAssetInfo {
    pub asset_id: String,
    pub asset_class: AssetClass,
    pub lifecycle: LifecycleState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version_id: Option<String>,
    pub metadata_revision: u64,
    pub placement: Placement,
    pub file_count: u64,
    pub total_size_bytes: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPlacementCheck {
    pub path: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_asset_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferReceiptView {
    pub transfer_id: String,
    pub direction: String,
    pub peer_library_id: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_digest: Option<String>,
    pub state: String,
    #[serde(default)]
    pub detail: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPreflightResult {
    pub library_id: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_library_id: Option<String>,
    pub asset_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<TransferAssetInfo>,
    pub can_export: bool,
    pub can_import: bool,
    /// Alias of `can_export` kept for callers that ask whether the local asset
    /// can be transferred out.
    pub transferable: bool,
    #[serde(default)]
    pub blockers: Vec<TransferBlocker>,
    pub placement: TransferPlacementCheck,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_export_receipt: Option<TransferReceiptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_import_receipt: Option<TransferReceiptView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferExportParams {
    pub transfer_id: String,
    pub asset_id: String,
    pub target_library_id: String,
    pub package_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferExportResult {
    pub transfer_id: String,
    pub asset_id: String,
    pub source_library_id: String,
    pub target_library_id: String,
    pub package_dir: String,
    pub package_digest: String,
    pub source_version_id: String,
    pub metadata_revision: u64,
    #[serde(default)]
    pub version_ids: Vec<String>,
    pub file_count: u64,
    pub total_size_bytes: u64,
    pub state: String,
    pub already_exported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferImportParams {
    pub transfer_id: String,
    pub source_library_id: String,
    pub package_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_override: Option<Placement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferImportResult {
    pub transfer_id: String,
    pub asset_id: String,
    pub source_library_id: String,
    pub target_library_id: String,
    #[serde(default)]
    pub version_ids: Vec<String>,
    pub current_version_id: String,
    pub placement: Placement,
    pub imported: bool,
    pub already_imported: bool,
    pub package_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferFinalizeParams {
    pub transfer_id: String,
    pub target_library_id: String,
    pub package_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferFinalizeResult {
    pub transfer_id: String,
    pub asset_id: String,
    pub target_library_id: String,
    pub lifecycle: LifecycleInfo,
    pub finalized: bool,
    pub already_finalized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferStatusParams {
    pub transfer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferStatusResult {
    pub transfer_id: String,
    #[serde(default)]
    pub receipts: Vec<TransferReceiptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<TransferReceiptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import: Option<TransferReceiptView>,
}

// ---------------------------------------------------------------------------
// admin.tenant.get / admin.tenant.set / admin.tenant.stats (contract §8.66)
// ---------------------------------------------------------------------------

/// Validation pattern for tenant ids: `[A-Za-z0-9._-]{1,64}`.
pub const MAX_TENANT_ID_CHARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantGetResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantSetParams {
    pub tenant_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantSetResult {
    pub tenant_id: String,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantEnsureParams {
    pub tenant_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantEnsureResult {
    pub tenant_id: String,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantStatsResult {
    pub library_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    pub library_path: String,
    pub runtime_dir: String,
    pub assets: u64,
    pub jobs: u64,
    pub audit_events: u64,
    pub events: u64,
}

// ---------------------------------------------------------------------------
// admin.search_service.* (contract §8.68)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchServiceStatus {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub snapshot_path: String,
    pub snapshot_exists: bool,
    pub snapshot_valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_index_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_generated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sha256: Option<String>,
    pub snapshot_document_count: u64,
    pub current_index_generation: u64,
    pub snapshot_in_sync: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceSetParams {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchServiceSetResult {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchServiceSyncResult {
    pub library_id: String,
    pub index_generation: u64,
    pub document_count: u64,
    pub snapshot_sha256: String,
    pub generated_at: String,
    pub snapshot_path: String,
}

// ---------------------------------------------------------------------------
// assets.merge_metadata / assets.merge_frame_structure (contract §8.69)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeDecision {
    Local,
    Current,
    Manual,
}

impl MergeDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            MergeDecision::Local => "local",
            MergeDecision::Current => "current",
            MergeDecision::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataMergeChoice {
    pub field: String,
    pub decision: MergeDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataMergeParams {
    pub asset_id: String,
    pub base_revision: u64,
    pub expected_revision: u64,
    pub patch: MetadataPatch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<MetadataMergeChoice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataMergeStatus {
    Merged,
    WouldMerge,
    NoChanges,
    WouldNoChanges,
    NeedsResolution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetadataMergeConflict {
    pub field: String,
    pub base: Value,
    pub local: Value,
    pub current: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetadataMergeDecision {
    pub field: String,
    pub decision: MergeDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetadataMergeResult {
    pub asset_id: String,
    pub base_revision: u64,
    pub expected_revision: u64,
    pub dry_run: bool,
    pub status: MetadataMergeStatus,
    #[serde(default)]
    pub conflicts: Vec<MetadataMergeConflict>,
    #[serde(default)]
    pub applied_fields: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<MetadataMergeDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetadataView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameStructureMergeChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<MergeDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameStructureMergeParams {
    pub asset_id: String,
    pub base_version_id: String,
    pub expected_version_id: String,
    pub frame_structure: FrameStructureSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<FrameStructureMergeChoice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStructureMergeStatus {
    Merged,
    WouldMerge,
    NoChanges,
    WouldNoChanges,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameStructureMergeDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub decision: MergeDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameStructureMergeResult {
    pub asset_id: String,
    pub base_version_id: String,
    pub expected_version_id: String,
    pub dry_run: bool,
    pub status: FrameStructureMergeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<FrameStructureSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<FrameStructureDiff>,
    #[serde(default)]
    pub decisions: Vec<FrameStructureMergeDecision>,
}

// ---------------------------------------------------------------------------
// Conflict decision records (contract §8.70)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictDecisionKind {
    Metadata,
    FrameStructure,
}

impl ConflictDecisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ConflictDecisionKind::Metadata => "metadata",
            ConflictDecisionKind::FrameStructure => "frame_structure",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictDecisionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ConflictDecisionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictDecisionView {
    pub decision_id: String,
    pub asset_id: String,
    pub kind: ConflictDecisionKind,
    pub base_ref: String,
    pub expected_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    pub choices: Vec<Value>,
    pub actor: Value,
    pub created_at: String,
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictDecisionListResult {
    pub decisions: Vec<ConflictDecisionView>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}
