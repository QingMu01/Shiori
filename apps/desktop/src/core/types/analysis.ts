import type { AnalysisTrigger, AssetClass, JobStatus, TaskKind } from "./enums.ts";

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

export interface AnalysisSettings {
  timezone: string;
  daily_budget_cents: number;
  max_concurrency: number;
}

export interface AnalysisWindow {
  start_local: string;
  end_local: string;
}

export interface AnalysisPolicy {
  task_kind: TaskKind;
  enabled: boolean;
  trigger: AnalysisTrigger;
  windows?: AnalysisWindow[];
  provider_id?: string | null;
  outbound_authorized: boolean;
}

export interface ProviderInfo {
  provider_id: string;
  kind: string;
  endpoint: string;
  model: string;
  version: string;
  capabilities: string[];
  cost_cents_per_call: number;
  api_key_env?: string;
  enabled: boolean;
  updated_at: string;
}

export interface AnalysisBatchParams {
  task_kind: TaskKind;
  asset_ids?: string[];
  asset_class?: AssetClass;
  collection_id?: string;
  retry_failed?: boolean;
}

export interface AnalysisBatchPreviewResult {
  task_kind: TaskKind;
  eligible_assets: number;
  pending_units: number;
  reusable_units: number;
  restricted_units: number;
  estimated_calls: number;
  estimated_cost_cents: number;
  wait_reason?: string;
  excluded: { asset_id: string; reason: string }[];
}

export interface AnalysisBatchSubmitResult {
  job_id: string;
  task_kind: TaskKind;
  status: JobStatus;
  unit_count: number;
  reused_count: number;
  estimated_cost_cents: number;
}

export interface PartialSequence {
  asset_id: string;
  version_id: string;
  processed_frames: number;
  applicable_frames: number;
  processed_segments?: number;
  applicable_segments?: number;
  frames_seen?: string[];
  coverage_intervals?: {
    start_index: number;
    end_index: number;
    start_frame_key: string;
    end_frame_key: string;
    frame_count: number;
  }[];
}

export interface AnalysisTaskCoverage {
  task_kind: TaskKind;
  covered_assets: number;
  partial_assets: number;
  waiting_assets: number;
  failed_assets: number;
  pending_assets: number;
  waiting: Record<string, number>;
  waiting_derived_paused?: number;
  waiting_task_disabled?: number;
  waiting_outbound_not_authorized?: number;
  waiting_provider_missing?: number;
  waiting_provider_disabled?: number;
  waiting_outside_schedule?: number;
  waiting_budget?: number;
  pending_units?: number;
  running_units?: number;
  units_total: number;
  units_queued: number;
  units_running: number;
  units_succeeded: number;
  units_failed: number;
  units_unknown: number;
  units_skipped: number;
}

export interface AnalysisCoverageResult {
  total_active: number;
  authoritative_descriptions: { covered: number; total: number };
  authoritative_tags: { covered: number; total: number };
  collection_id?: string;
  machine_suggestions: { assets_with_suggestions: number; total: number };
  tasks: AnalysisTaskCoverage[];
  visual_partial_sequences: PartialSequence[];
  ocr_partial_sequences: PartialSequence[];
  semantic_partial_sequences: PartialSequence[];
}

export interface AnalysisUsageEntry {
  job_id?: string;
  task_kind: string;
  asset_id?: string;
  version_id?: string;
  frame_key?: string;
  provider_id: string;
  model: string;
  model_version: string;
  cost_cents: number;
  status: string;
  created_at: string;
  settled_at?: string;
  failure_reason?: string;
}

export interface AnalysisUsageResult {
  day: string;
  timezone: string;
  daily_budget_cents: number;
  spent_cents: number;
  reserved_cents: number;
  remaining_cents: number;
  entries: AnalysisUsageEntry[];
}
