//! `jobs.get`, `jobs.cancel` and `jobs.list`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::analysis::AnalysisBatchJobResult;
use super::export::ExportJobResult;
use super::import::ImportCommitJobResult;
use super::media::MediaIndexJobResult;
use super::save_as::SaveAsJobResult;
use crate::error::ApiError;
use crate::model::{JobKind, JobOwner, JobProgress, JobStatus};

// ---------------------------------------------------------------------------
// jobs.get
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetJobParams {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobResult {
    ImportCommit(ImportCommitJobResult),
    AnalysisBatch(AnalysisBatchJobResult),
    ExportAssets(ExportJobResult),
    SaveAs(SaveAsJobResult),
    MediaIndex(MediaIndexJobResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobHistoryEntry {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    #[serde(default)]
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub job_id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub attempts: u32,
    pub progress: JobProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    pub owner: JobOwner,
    pub library_visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
    #[serde(default)]
    pub history: Vec<JobHistoryEntry>,
}

// ---------------------------------------------------------------------------
// jobs.cancel
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelJobParams {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCancelOutcome {
    Cancelled,
    CancelRequested,
    AlreadyCancelled,
    AlreadyTerminal,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl JobCancelOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            JobCancelOutcome::Cancelled => "cancelled",
            JobCancelOutcome::CancelRequested => "cancel_requested",
            JobCancelOutcome::AlreadyCancelled => "already_cancelled",
            JobCancelOutcome::AlreadyTerminal => "already_terminal",
            JobCancelOutcome::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for JobCancelOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "cancelled" => JobCancelOutcome::Cancelled,
            "cancel_requested" => JobCancelOutcome::CancelRequested,
            "already_cancelled" => JobCancelOutcome::AlreadyCancelled,
            "already_terminal" => JobCancelOutcome::AlreadyTerminal,
            _ => JobCancelOutcome::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedJobOutput {
    pub kind: String,
    pub id: String,
    pub status: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobCancelResult {
    pub job_id: String,
    pub kind: JobKind,
    pub previous_status: JobStatus,
    pub status: JobStatus,
    pub cancel_outcome: JobCancelOutcome,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub published_outputs: Vec<PublishedJobOutput>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// jobs.list
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobsListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<JobKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `JobView` without `result`/`error`; fetch those with `jobs.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSummary {
    pub job_id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub attempts: u32,
    pub progress: JobProgress,
    pub owner: JobOwner,
    pub library_visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsListResult {
    pub jobs: Vec<JobSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}
