//! `admin.retention.*` and `admin.trash.list`.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::model::{AssetClass, BatchStatus, LifecycleInfo, Placement};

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
