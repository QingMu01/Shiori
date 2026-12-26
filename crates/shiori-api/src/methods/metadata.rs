//! `assets.update_metadata`, `assets.revert_metadata` and `assets.review_metadata`.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::model::{BatchStatus, MetadataPatch, MetadataView};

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
