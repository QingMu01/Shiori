//! Controlled export and deliveries: `assets.export`, `deliveries.list` / `deliveries.get`.

use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::model::{AssetClass, JobStatus, ProcessorRef, TimedSamplingSpec};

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
