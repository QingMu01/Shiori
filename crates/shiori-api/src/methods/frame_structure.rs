//! `assets.frame_structure.detect` and `assets.set_frame_structure`.

use serde::{Deserialize, Serialize};

use super::import::{FrameStructureSpec, ImportWarning};
use super::lifecycle::PlannedVersion;
use crate::model::{FrameStructureSummary, VersionView};

// ---------------------------------------------------------------------------
// assets.frame_structure.detect
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStructureCandidateSource {
    AtlasDescription,
    Detected,
    Single,
}

pub type DetectCandidateSourceKind = FrameStructureCandidateSource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetectFrameStructureParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectFrameStructureCandidate {
    pub candidate_id: String,
    pub source_kind: FrameStructureCandidateSource,
    pub label: String,
    pub confidence: f64,
    pub frame_structure: FrameStructureSpec,
    pub frame_structure_summary: FrameStructureSummary,
    pub warnings: Vec<ImportWarning>,
}

pub type DetectedFrameStructureCandidate = DetectFrameStructureCandidate;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectFrameStructureResult {
    pub source: String,
    pub source_width: u32,
    pub source_height: u32,
    pub source_sha256: String,
    pub candidates: Vec<DetectFrameStructureCandidate>,
}

// ---------------------------------------------------------------------------
// assets.set_frame_structure
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFrameStructureParams {
    pub asset_id: String,
    pub expected_version: String,
    pub frame_structure: FrameStructureSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetFrameStructureStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    WouldUnchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureFrameChange {
    pub frame_key: String,
    #[serde(default)]
    pub fields: Vec<String>,
}

pub type FrameDiffEntry = FrameStructureFrameChange;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureSequenceChange {
    pub name: String,
    #[serde(default)]
    pub fields: Vec<String>,
}

pub type SequenceDiffEntry = FrameStructureSequenceChange;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStructureDiff {
    pub changed: bool,
    pub mode_changed: bool,
    pub grid_changed: bool,
    #[serde(default)]
    pub frame_keys_added: Vec<String>,
    #[serde(default)]
    pub frame_keys_removed: Vec<String>,
    #[serde(default)]
    pub frames_changed: Vec<FrameStructureFrameChange>,
    pub frames_reordered: bool,
    #[serde(default)]
    pub sequences_added: Vec<String>,
    #[serde(default)]
    pub sequences_removed: Vec<String>,
    #[serde(default)]
    pub sequences_changed: Vec<FrameStructureSequenceChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetFrameStructureResult {
    pub asset_id: String,
    pub dry_run: bool,
    pub applied: bool,
    pub changed: bool,
    pub status: SetFrameStructureStatus,
    pub previous_version_id: String,
    pub current_version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlannedVersion>,
    pub diff: FrameStructureDiff,
    #[serde(default)]
    pub warnings: Vec<ImportWarning>,
}
