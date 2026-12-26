//! Session-scoped candidate sets (design §8.4, contract §8.47).

use serde::{Deserialize, Serialize};

use super::metadata::{MetadataUpdateMode, UpdateMetadataItemStatus};
use super::preview::FrameSelector;
use crate::error::ApiError;
use crate::model::{
    AssetView, BatchStatus, MetadataPatch, MetadataView, PreviewBackground, PreviewKind,
    PreviewManifest, PrincipalRef,
};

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
    pub frame_selector: Option<FrameSelector>,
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
