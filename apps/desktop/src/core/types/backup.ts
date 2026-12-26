import type { RebuildIndexScope } from "./enums.ts";
import type { JobProgress } from "./jobs.ts";

// ---------------------------------------------------------------------------
// Backup, restore and diagnostics (stage 3.2/3.3)
// ---------------------------------------------------------------------------

export interface BackupCreateParams {
  destination: string;
}

export interface BackupInfo {
  backup_id: string;
  path: string;
  created_at: string;
  library_id: string;
  library_schema_version: number;
  snapshot_sha256: string;
  catalog_sha256: string;
  library_meta_sha256: string;
  blob_count: number;
  blob_bytes: number;
}

export interface BackupIssue {
  code: string;
  detail?: string;
}

export interface BackupVerifyParams {
  path: string;
}

export interface BackupVerifyResult {
  valid: boolean;
  backup_id?: string;
  library_id?: string;
  library_schema_version?: number;
  snapshot_sha256?: string;
  blob_count?: number;
  issues: BackupIssue[];
}

export interface BackupRestoreParams {
  backup_path: string;
  target_path: string;
  expected_snapshot_sha256?: string;
}

export interface RestoreResult {
  library_id: string;
  library_path: string;
  library_schema_version: number;
  backup_id: string;
  snapshot_sha256: string;
  blobs_verified: number;
  sessions_revoked: number;
  derived_cleared: boolean;
  rebuild_required: boolean;
  requires_session_reissue: boolean;
  warnings: string[];
}

export interface RebuildIndexParams {
  scope?: RebuildIndexScope;
}

export interface RebuildIndexResult {
  scope: string;
  cleared_search_documents: number;
  cleared_derived_outputs: number;
  cleared_outbox_entries: number;
  removed_preview_files: number;
  cleared_analysis_units: number;
  cleared_analysis_results: number;
  cleared_analysis_vectors: number;
  scheduled_version_stats: number;
  scheduled_previews: number;
  search_documents_reconcile: boolean;
  index_generation: number;
}

export interface JobDiagnoseServer {
  server_version: string;
  library_id: string;
  library_schema_version: number;
  started_at: string;
  derived_paused: boolean;
  index_paused: boolean;
  index_generation: number;
}

export interface JobDiagnoseQueue {
  kind: string;
  status: string;
  count: number;
  oldest_age_seconds: number;
}

export interface JobDiagnoseItem {
  job_id: string;
  kind: string;
  status: string;
  created_at: string;
  started_at?: string;
  finished_at?: string;
  age_seconds: number;
  stale: boolean;
  attempts: number;
  pending_items: number;
  progress: JobProgress;
  error_reason?: string;
}

export interface JobDiagnoseFinding {
  code: string;
  count: number;
}

export interface DiagnoseJobsParams {
  job_id?: string;
  stale_after_seconds?: number;
  limit?: number;
}

export interface JobDiagnoseResult {
  server: JobDiagnoseServer;
  queues: JobDiagnoseQueue[];
  outbox: { pending: number; oldest_age_seconds: number };
  reconcile: { search_documents_reconcile: boolean };
  registered_kinds: string[];
  jobs_truncated: boolean;
  jobs: JobDiagnoseItem[];
  findings: JobDiagnoseFinding[];
}
