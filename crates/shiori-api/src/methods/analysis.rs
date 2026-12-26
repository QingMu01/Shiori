//! Analysis providers, settings, policies, batches, coverage and usage (contract §8.50).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{AssetClass, JobStatus};

// ---------------------------------------------------------------------------
// Analysis: providers, settings, policies, batches, coverage and usage
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    SemanticAnalysis,
    TextEmbedding,
    VisualEmbedding,
    Ocr,
    Transcription,
    /// Usage-ledger-only variant for read-time query embeddings; not a
    /// configured provider capability or policy task.
    QueryEmbedding,
    /// Optional read-time capability of a visual provider.
    MultimodalRerank,
    /// Forward-compatible catch-all for newer protocol-compatible values.
    Unknown,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskKind::SemanticAnalysis => "semantic_analysis",
            TaskKind::TextEmbedding => "text_embedding",
            TaskKind::VisualEmbedding => "visual_embedding",
            TaskKind::Ocr => "ocr",
            TaskKind::Transcription => "transcription",
            TaskKind::QueryEmbedding => "query_embedding",
            TaskKind::MultimodalRerank => "multimodal_rerank",
            TaskKind::Unknown => "unknown",
        }
    }
}

impl<'de> Deserialize<'de> for TaskKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(match value.as_str() {
            "semantic_analysis" => TaskKind::SemanticAnalysis,
            "text_embedding" => TaskKind::TextEmbedding,
            "visual_embedding" => TaskKind::VisualEmbedding,
            "ocr" => TaskKind::Ocr,
            "transcription" => TaskKind::Transcription,
            "query_embedding" => TaskKind::QueryEmbedding,
            "multimodal_rerank" => TaskKind::MultimodalRerank,
            _ => TaskKind::Unknown,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisTrigger {
    Auto,
    Manual,
    Scheduled,
}

impl AnalysisTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisTrigger::Auto => "auto",
            AnalysisTrigger::Manual => "manual",
            AnalysisTrigger::Scheduled => "scheduled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisProviderKind {
    HttpJson,
}

impl AnalysisProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisProviderKind::HttpJson => "http_json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisWindow {
    pub start_local: String,
    pub end_local: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisProviderDeployment {
    #[default]
    External,
    Local,
    Hybrid,
}

impl AnalysisProviderDeployment {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisProviderDeployment::External => "external",
            AnalysisProviderDeployment::Local => "local",
            AnalysisProviderDeployment::Hybrid => "hybrid",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == AnalysisProviderDeployment::External
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAnalysisProviderParams {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub version: String,
    pub capabilities: Vec<TaskKind>,
    pub cost_cents_per_call: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "AnalysisProviderDeployment::is_default"
    )]
    pub deployment: AnalysisProviderDeployment,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_capabilities: Vec<TaskKind>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared_image_text_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderInfo {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub version: String,
    pub capabilities: Vec<TaskKind>,
    pub cost_cents_per_call: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub enabled: bool,
    pub updated_at: String,
    #[serde(
        default,
        skip_serializing_if = "AnalysisProviderDeployment::is_default"
    )]
    pub deployment: AnalysisProviderDeployment,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_capabilities: Vec<TaskKind>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared_image_text_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAnalysisProviderResult {
    pub provider: AnalysisProviderInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAnalysisProvidersResult {
    pub providers: Vec<AnalysisProviderInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveAnalysisProviderParams {
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveAnalysisProviderResult {
    pub provider_id: String,
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSettings {
    pub timezone: String,
    pub daily_budget_cents: u64,
    pub max_concurrency: u32,
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        Self {
            timezone: "UTC".to_string(),
            daily_budget_cents: 0,
            max_concurrency: 1,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAnalysisSettingsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_cents: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisPolicy {
    pub task_kind: TaskKind,
    pub enabled: bool,
    pub trigger: AnalysisTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<AnalysisWindow>>,
    #[serde(default)]
    pub provider_id: Option<String>,
    pub outbound_authorized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisPolicyListResult {
    pub policies: Vec<AnalysisPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAnalysisPolicyParams {
    pub task_kind: TaskKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisBatchParams {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    /// Mutually exclusive with `asset_ids` and `collection_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<AssetClass>,
    /// Mutually exclusive with `asset_ids` and `asset_class`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisBatchByClassParams {
    pub task_kind: TaskKind,
    pub asset_class: AssetClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchExcluded {
    pub asset_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchPreviewResult {
    pub task_kind: TaskKind,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default)]
    pub excluded: Vec<AnalysisBatchExcluded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchSubmitResult {
    pub job_id: String,
    pub task_kind: TaskKind,
    pub status: JobStatus,
    pub unit_count: u64,
    pub reused_count: u64,
    pub estimated_cost_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUnitError {
    pub reason: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchCounts {
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub waiting: u64,
    pub reused: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchUnitOutcome {
    pub asset_id: String,
    pub version_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<u64>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AnalysisUnitError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisBatchJobResult {
    pub task_kind: TaskKind,
    pub counts: AnalysisBatchCounts,
    pub items: Vec<AnalysisBatchUnitOutcome>,
    pub items_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCoverageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    /// Restricts the scope to the collection's active members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageFraction {
    pub covered: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionCoverage {
    pub assets_with_suggestions: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisTaskCoverage {
    pub task_kind: TaskKind,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub waiting_assets: u64,
    pub failed_assets: u64,
    pub pending_assets: u64,
    #[serde(default)]
    pub waiting: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_units: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub running_units: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_derived_paused: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_task_disabled: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_outbound_not_authorized: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_provider_missing: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_provider_disabled: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_outside_schedule: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub waiting_budget: u64,
    pub units_total: u64,
    pub units_queued: u64,
    pub units_running: u64,
    pub units_succeeded: u64,
    pub units_failed: u64,
    pub units_unknown: u64,
    pub units_skipped: u64,
}

pub(super) fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticCoverageInterval {
    pub start_index: u32,
    pub end_index: u32,
    pub start_frame_key: String,
    pub end_frame_key: String,
    pub frame_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticPartialSequence {
    pub asset_id: String,
    pub version_id: String,
    pub processed_frames: u64,
    pub applicable_frames: u64,
    pub processed_segments: u64,
    pub applicable_segments: u64,
    pub frames_seen: Vec<String>,
    pub coverage_intervals: Vec<SemanticCoverageInterval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCoverageResult {
    pub total_active: u64,
    pub authoritative_descriptions: CoverageFraction,
    pub authoritative_tags: CoverageFraction,
    pub machine_suggestions: SuggestionCoverage,
    /// Echoes the requested collection scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    pub tasks: Vec<AnalysisTaskCoverage>,
    #[serde(default)]
    pub visual_partial_sequences: Vec<VisualPartialSequence>,
    #[serde(default)]
    pub ocr_partial_sequences: Vec<OcrPartialSequence>,
    #[serde(default)]
    pub semantic_partial_sequences: Vec<SemanticPartialSequence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisUsageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_key: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub cost_cents: u64,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    #[serde(default = "default_true")]
    pub external: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageProviderSummary {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub external_calls: u64,
    pub local_calls: u64,
    pub external_spent_cents: u64,
    pub local_spent_cents: u64,
    pub reserved_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisUsageResult {
    pub day: String,
    pub timezone: String,
    pub daily_budget_cents: u64,
    pub spent_cents: u64,
    pub reserved_cents: u64,
    pub remaining_cents: u64,
    #[serde(default)]
    pub external_calls: u64,
    #[serde(default)]
    pub external_spent_cents: u64,
    #[serde(default)]
    pub local_calls: u64,
    #[serde(default)]
    pub local_spent_cents: u64,
    #[serde(default)]
    pub providers: Vec<AnalysisUsageProviderSummary>,
    pub entries: Vec<AnalysisUsageEntry>,
}
