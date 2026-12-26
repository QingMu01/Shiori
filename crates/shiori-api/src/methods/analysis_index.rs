//! Analysis index heads, switching and comparison (design §10, contract §8.51+).

use serde::{Deserialize, Serialize};

use super::analysis::{
    AnalysisBatchExcluded, AnalysisBatchSubmitResult, AnalysisProviderDeployment,
    AnalysisProviderKind, TaskKind,
};
use super::search::SearchFilters;
use crate::model::{AssetClass, JobProgress, JobStatus};

// ---------------------------------------------------------------------------
// Analysis index heads, switching and comparison (design §10, contract §8.51+)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisTaskLocality {
    Local,
    External,
}

impl AnalysisTaskLocality {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisTaskLocality::Local => "local",
            AnalysisTaskLocality::External => "external",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchTarget {
    pub task_kind: TaskKind,
    pub provider_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchParams {
    pub targets: Vec<AnalysisSwitchTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_class: Option<AssetClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchTargetPreview {
    pub task_kind: TaskKind,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_generation: Option<u32>,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<String>,
    #[serde(default)]
    pub excluded: Vec<AnalysisBatchExcluded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchSummary {
    pub targets: u64,
    pub eligible_assets: u64,
    pub pending_units: u64,
    pub reusable_units: u64,
    pub restricted_units: u64,
    pub estimated_calls: u64,
    pub estimated_cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchPreviewResult {
    pub targets: Vec<AnalysisSwitchTargetPreview>,
    pub summary: AnalysisSwitchSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchTargetSubmit {
    pub task_kind: TaskKind,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    pub submit: AnalysisBatchSubmitResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchSubmitResult {
    pub targets: Vec<AnalysisSwitchTargetSubmit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadTarget {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub generation: u32,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_job_id: Option<String>,
    pub activated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadView {
    pub task_kind: TaskKind,
    pub active: IndexHeadTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<IndexHeadTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchActivateParams {
    pub task_kind: TaskKind,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_partial: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisSwitchRollbackParams {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisSwitchRollbackResult {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    pub fallback_to_policy: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisIndexStatusParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<TaskKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexBuildJobView {
    pub job_id: String,
    pub status: JobStatus,
    pub progress: JobProgress,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceCoverage {
    pub total_active: u64,
    pub applicable_assets: u64,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub pending_assets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHeadStatusView {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_job: Option<IndexBuildJobView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<IndexSpaceCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_coverage: Option<IndexSpaceCoverage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceTaskCoverage {
    pub task_kind: TaskKind,
    pub total_active: u64,
    pub applicable_assets: u64,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub pending_assets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceUsage {
    pub total_calls: u64,
    pub succeeded_calls: u64,
    pub failed_calls: u64,
    pub unknown_calls: u64,
    pub reserved_calls: u64,
    pub cost_cents: u64,
    pub external_calls: u64,
    pub local_calls: u64,
    pub external_cost_cents: u64,
    pub local_cost_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexSpaceView {
    pub space_id: String,
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub tasks: Vec<TaskKind>,
    pub shared_image_text_space: bool,
    pub dimensions: Vec<u32>,
    pub dimension_consistent: bool,
    pub active: bool,
    pub previous: bool,
    pub coverage: Vec<IndexSpaceTaskCoverage>,
    pub usage: IndexSpaceUsage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexUsageToday {
    pub day: String,
    pub external_calls: u64,
    pub external_spent_cents: u64,
    pub local_calls: u64,
    pub local_spent_cents: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisIndexStatusResult {
    pub heads: Vec<IndexHeadStatusView>,
    pub spaces: Vec<IndexSpaceView>,
    pub usage_today: IndexUsageToday,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCapabilitiesParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderTaskCapability {
    pub task_kind: TaskKind,
    pub locality: AnalysisTaskLocality,
    pub requires_outbound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default)]
    pub dimensions: Vec<u32>,
    pub dimension_consistent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisProviderCapabilityView {
    pub provider_id: String,
    pub kind: AnalysisProviderKind,
    pub endpoint: String,
    pub model: String,
    pub model_version: String,
    pub enabled: bool,
    pub deployment: AnalysisProviderDeployment,
    pub local_capabilities: Vec<TaskKind>,
    pub shared_image_text_space: bool,
    pub capabilities: Vec<TaskKind>,
    pub tasks: Vec<AnalysisProviderTaskCapability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisActiveTaskView {
    pub task_kind: TaskKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<IndexHeadView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_head_generation: Option<u32>,
    pub provider_state: String,
    pub local: bool,
    pub requires_outbound: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisTaskCoverageSummary {
    pub task_kind: TaskKind,
    pub covered_assets: u64,
    pub partial_assets: u64,
    pub waiting_assets: u64,
    pub failed_assets: u64,
    pub pending_assets: u64,
    pub total_active: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCapabilitiesSummary {
    pub total_active: u64,
    pub semantic_indexed: u64,
    pub text_vector_indexed: u64,
    pub visual_vector_indexed: u64,
    pub task_coverage: Vec<AnalysisTaskCoverageSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCapabilitiesResult {
    pub providers: Vec<AnalysisProviderCapabilityView>,
    pub active_heads: Vec<IndexHeadView>,
    pub tasks: Vec<AnalysisActiveTaskView>,
    pub summary: AnalysisCapabilitiesSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisHeadSelector {
    Active,
    Previous,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<AnalysisHeadSelector>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareSample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub query: String,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub must_exclude_asset_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_result: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisCompareParams {
    pub task_kind: TaskKind,
    pub from: AnalysisCompareSelector,
    pub to: AnalysisCompareSelector,
    pub samples: Vec<AnalysisCompareSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisCompareSpaceInfo {
    pub provider_id: String,
    pub model: String,
    pub model_version: String,
    pub space_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareQueryResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub query: String,
    pub result_asset_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_result_correct: Option<bool>,
    pub hard_constraint_violations: u64,
    pub provider_calls: u64,
    pub cost_cents: u64,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareMetrics {
    pub queries: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result_accuracy: f64,
    pub hard_constraint_violations: u64,
    pub provider_calls: u64,
    pub cost_cents: u64,
    pub per_query: Vec<AnalysisCompareQueryResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisCompareDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall_at_k: Option<f64>,
    pub mrr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ndcg_at_k: Option<f64>,
    pub no_result_accuracy: f64,
    pub hard_constraint_violations: i64,
    pub provider_calls: i64,
    pub cost_cents: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisIndexCompareResult {
    pub task_kind: TaskKind,
    pub from: AnalysisCompareSpaceInfo,
    pub to: AnalysisCompareSpaceInfo,
    pub sample_hash: String,
    pub k: u32,
    pub from_metrics: AnalysisCompareMetrics,
    pub to_metrics: AnalysisCompareMetrics,
    pub delta: AnalysisCompareDelta,
    #[serde(default)]
    pub notes: Vec<String>,
}
