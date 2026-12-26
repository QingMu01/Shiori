import type { ApiError } from "./common.ts";
import type { ExportJobResult } from "./delivery.ts";
import type { JobKind, JobStatus, TaskKind } from "./enums.ts";
import type { SaveAsJobResult } from "./saveAs.ts";

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

export interface JobProgress {
  completed: number;
  total: number;
}

export interface JobSummary {
  job_id: string;
  kind: JobKind;
  status: JobStatus;
  created_at: string;
  started_at?: string;
  finished_at?: string;
  attempts: number;
  progress: JobProgress;
  owner: { kind: string; session_id?: string };
  library_visible: boolean;
}

export interface JobsListResult {
  jobs: JobSummary[];
  next_cursor?: string;
  has_more: boolean;
}

export interface ImportCommitJobResult {
  draft_id: string;
  items: {
    index: number;
    source: string;
    ok: boolean;
    asset_id?: string;
    version_id?: string;
    error?: ApiError;
  }[];
  success_count: number;
  failure_count: number;
}

export interface AnalysisUnitError {
  reason: string;
  message: string;
  http_status?: number;
}

export interface AnalysisBatchJobResult {
  task_kind: TaskKind;
  counts: { total: number; succeeded: number; failed: number; waiting: number; reused: number };
  items: {
    asset_id: string;
    version_id: string;
    frame_key?: string;
    unit_id?: string;
    status: "succeeded" | "failed" | "waiting" | "stale" | string;
    wait_reason?: string;
    error?: AnalysisUnitError;
    provider_id?: string;
    model?: string;
  }[];
  items_truncated: boolean;
}

export interface JobView extends JobSummary {
  result?: {
    import_commit?: ImportCommitJobResult;
    analysis_batch?: AnalysisBatchJobResult;
    export_assets?: ExportJobResult;
    save_as?: SaveAsJobResult;
  };
  error?: ApiError;
}
