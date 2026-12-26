//! `ExportManifest` v1 (contract §9.4).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{
    AssetClass, FileRole, FrameStructureMode, GridSpec, Point, Rational, Rect, Size,
    TimedSamplingPlan, TimedSamplingSpec,
};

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
