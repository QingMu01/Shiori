//! Content and lifecycle commands: `assets.replace_content`, trash/restore, `assets.move` and `assets.restore_version`.

use serde::{Deserialize, Serialize};

use super::import::{FileSpec, FrameStructureSpec, ImportWarning};
use crate::error::ApiError;
use crate::model::{
    AssetClass, BatchStatus, FileRefView, FrameMapView, FrameStructureSummary, LifecycleInfo,
    Placement, SequenceView, TechnicalFacts, VersionView,
};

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
