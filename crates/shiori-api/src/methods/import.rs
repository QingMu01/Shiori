//! `assets.import.plan` / `assets.import.commit` manifests and results.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;
use crate::model::{
    AssetClass, BatchStatus, FileRefView, FileRole, FrameMapView, FrameStructureMode,
    FrameStructureSummary, GridSpec, JobStatus, MetadataFields, Placement, Point,
    PreviewBackground, PreviewManifest, Rect, SequenceView, Size, TechnicalFacts,
};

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
