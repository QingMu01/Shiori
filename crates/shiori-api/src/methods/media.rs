//! `content.audition` and timed media index (`admin.media_index.submit`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::content::ContentWarning;
use crate::model::{ProcessorRef, TimedToolRef};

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
