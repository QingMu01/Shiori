//! Backup, restore, index rebuild and job diagnostics (contract §8.42–§8.44).

use serde::{Deserialize, Serialize};

use crate::model::JobProgress;

// ---------------------------------------------------------------------------
// Backup, restore and diagnostics (contract §8.42–§8.44)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupCreateParams {
    pub destination: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub backup_id: String,
    pub path: String,
    pub created_at: String,
    pub library_id: String,
    pub library_schema_version: u32,
    pub snapshot_sha256: String,
    pub catalog_sha256: String,
    pub library_meta_sha256: String,
    pub blob_count: u64,
    pub blob_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupIssue {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupVerifyParams {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupVerifyResult {
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_count: Option<u64>,
    pub issues: Vec<BackupIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupRestoreParams {
    pub backup_path: String,
    pub target_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_snapshot_sha256: Option<String>,
}

pub type RestoreLibraryParams = BackupRestoreParams;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreResult {
    pub library_id: String,
    pub library_path: String,
    pub library_schema_version: u32,
    pub backup_id: String,
    pub snapshot_sha256: String,
    pub blobs_verified: u64,
    pub sessions_revoked: u64,
    pub derived_cleared: bool,
    pub rebuild_required: bool,
    pub requires_session_reissue: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebuildIndexScope {
    All,
    Search,
}

impl RebuildIndexScope {
    pub fn as_str(self) -> &'static str {
        match self {
            RebuildIndexScope::All => "all",
            RebuildIndexScope::Search => "search",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebuildIndexParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<RebuildIndexScope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildIndexResult {
    pub scope: String,
    pub cleared_search_documents: u64,
    pub cleared_derived_outputs: u64,
    pub cleared_outbox_entries: u64,
    pub removed_preview_files: u64,
    pub cleared_analysis_units: u64,
    pub cleared_analysis_results: u64,
    pub cleared_analysis_vectors: u64,
    pub scheduled_version_stats: u64,
    pub scheduled_previews: u64,
    pub search_documents_reconcile: bool,
    pub index_generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnoseJobsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_after_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseServer {
    pub server_version: String,
    pub library_id: String,
    pub library_schema_version: u32,
    pub started_at: String,
    pub derived_paused: bool,
    pub index_paused: bool,
    pub index_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseQueue {
    pub kind: String,
    pub status: String,
    pub count: u32,
    pub oldest_age_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseOutbox {
    pub pending: u64,
    pub oldest_age_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseReconcile {
    pub search_documents_reconcile: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseItem {
    pub job_id: String,
    pub kind: String,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub age_seconds: u64,
    pub stale: bool,
    pub attempts: u32,
    pub pending_items: u32,
    pub progress: JobProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseFinding {
    pub code: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDiagnoseResult {
    pub server: JobDiagnoseServer,
    pub queues: Vec<JobDiagnoseQueue>,
    pub outbox: JobDiagnoseOutbox,
    pub reconcile: JobDiagnoseReconcile,
    pub registered_kinds: Vec<String>,
    pub jobs_truncated: bool,
    pub jobs: Vec<JobDiagnoseItem>,
    pub findings: Vec<JobDiagnoseFinding>,
}
