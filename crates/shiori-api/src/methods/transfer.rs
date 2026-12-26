//! Cross-library transfer (`admin.transfer.*`, design §16, contract §8.65).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{AssetClass, LifecycleInfo, LifecycleState, Placement};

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
