import type { ApiError, JsonObject } from "./common.ts";
import type { ApprovalDecision, ApprovalRequesterKind, ApprovalStatus } from "./enums.ts";

// ---------------------------------------------------------------------------
// Approvals (stage 3.2)
// ---------------------------------------------------------------------------

export interface ApprovalPolicy {
  bulk_delete_threshold: number;
  approval_ttl_seconds: number;
  restricted_field_approval: boolean;
  max_pending_per_session: number;
  updated_at?: string;
}

export interface ApprovalRequester {
  kind: ApprovalRequesterKind;
  principal_id: string;
  session_id?: string;
}

export interface ApprovalView {
  approval_id: string;
  action: string;
  status: ApprovalStatus;
  requester: ApprovalRequester;
  target_session_id?: string;
  params: JsonObject;
  payload_digest: string;
  preview_digest: string;
  created_at: string;
  expires_at: string;
  decided_at?: string;
  decided_by?: unknown;
  decision_reason?: string;
  executed_at?: string;
  execution_result?: unknown;
  execution_error?: ApiError;
  revoked_at?: string;
  revoked_reason?: string;
}

export interface ApprovalSummary {
  approval_id: string;
  action: string;
  status: ApprovalStatus;
  requester: ApprovalRequester;
  target_session_id?: string;
  payload_digest: string;
  preview_digest: string;
  created_at: string;
  expires_at: string;
  decided_at?: string;
  decided_by?: unknown;
  decision_reason?: string;
  executed_at?: string;
  revoked_at?: string;
  revoked_reason?: string;
}

export interface ApprovalPolicySetParams {
  bulk_delete_threshold?: number;
  approval_ttl_seconds?: number;
  restricted_field_approval?: boolean;
  max_pending_per_session?: number;
}

export interface ApprovalListParams {
  status?: ApprovalStatus;
  action?: string;
  session_id?: string;
  limit?: number;
  cursor?: string;
}

export interface ApprovalListResult {
  approvals: ApprovalSummary[];
  next_cursor?: string;
  has_more: boolean;
}

export interface ApprovalGetParams {
  approval_id: string;
}

export interface ApprovalDecideParams {
  approval_id: string;
  decision: ApprovalDecision;
  reason?: string;
}

export interface ApprovalExecuteParams {
  approval_id: string;
}

export interface ApprovalRevokeParams {
  approval_id: string;
  reason?: string;
}

export interface ApprovalExecuteResult {
  approval_id: string;
  action: string;
  status: string;
  executed_at: string;
  result: unknown;
}
