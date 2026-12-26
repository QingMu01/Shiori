//! Metadata and frame-structure merge plus conflict decision records (contract §8.69–§8.70).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::frame_structure::FrameStructureDiff;
use super::import::FrameStructureSpec;
use crate::model::{FrameStructureSummary, MetadataPatch, MetadataView};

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
