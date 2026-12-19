/**
 * Pure helpers for the approval page and policy form. Core owns the approval
 * state machine and validation; these helpers only decide which actions the
 * UI can offer and translate form text into request parameters.
 */

import type { ApprovalPolicy, ApprovalPolicySetParams } from "./types.ts";

export const EXECUTABLE_APPROVAL_ACTIONS = [
  "session.set_tier",
  "session.grant_output_root",
  "session.revoke_output_root",
  "output_root.add",
  "output_root.remove",
  "admin.retention.purge",
] as const;

export function isExecutableApprovalAction(action: string): boolean {
  return (EXECUTABLE_APPROVAL_ACTIONS as readonly string[]).includes(action);
}

export function canDecideApproval(status: string): boolean {
  return status === "pending";
}

export function canExecuteApproval(status: string, action: string): boolean {
  return status === "approved" && isExecutableApprovalAction(action);
}

export function canRevokeApproval(status: string): boolean {
  return status === "pending" || status === "approved";
}

export interface ApprovalPolicyForm {
  bulk_delete_threshold: string;
  approval_ttl_seconds: string;
  restricted_field_approval: boolean;
  max_pending_per_session: string;
}

export interface ApprovalPolicyFieldError {
  field: string;
  reason: "invalid_type" | "out_of_range";
  message: string;
}

export function approvalPolicyFormFrom(policy: ApprovalPolicy): ApprovalPolicyForm {
  return {
    bulk_delete_threshold: String(policy.bulk_delete_threshold),
    approval_ttl_seconds: String(policy.approval_ttl_seconds),
    restricted_field_approval: policy.restricted_field_approval,
    max_pending_per_session: String(policy.max_pending_per_session),
  };
}

export function approvalPolicyDirty(form: ApprovalPolicyForm, policy: ApprovalPolicy): boolean {
  const current = approvalPolicyFormFrom(policy);
  return (
    form.bulk_delete_threshold.trim() !== current.bulk_delete_threshold ||
    form.approval_ttl_seconds.trim() !== current.approval_ttl_seconds ||
    form.restricted_field_approval !== current.restricted_field_approval ||
    form.max_pending_per_session.trim() !== current.max_pending_per_session
  );
}

function parseBoundedInteger(
  text: string,
  field: string,
  label: string,
  min: number,
  max: number,
): { value?: number; error?: ApprovalPolicyFieldError } {
  const trimmed = text.trim();
  if (!/^[+-]?\d+$/.test(trimmed)) {
    return { error: { field, reason: "invalid_type", message: `${label}必须是整数` } };
  }
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    return { error: { field, reason: "out_of_range", message: `${label}必须在 ${min}–${max} 之间` } };
  }
  return { value };
}

/**
 * Builds a partial `admin.approval.policy.set` patch with only changed fields.
 * The ranges mirror the contract so a typo is caught before sending; Core
 * remains the authority and its errors are still displayed as-is.
 */
export function buildApprovalPolicyPatch(
  form: ApprovalPolicyForm,
  current: ApprovalPolicy,
): { params: ApprovalPolicySetParams; error?: ApprovalPolicyFieldError } {
  const previous = approvalPolicyFormFrom(current);
  const params: ApprovalPolicySetParams = {};

  if (form.bulk_delete_threshold.trim() !== previous.bulk_delete_threshold) {
    const parsed = parseBoundedInteger(form.bulk_delete_threshold, "bulk_delete_threshold", "批量删除阈值", 0, 1000);
    if (parsed.error) return { params, error: parsed.error };
    params.bulk_delete_threshold = parsed.value;
  }
  if (form.approval_ttl_seconds.trim() !== previous.approval_ttl_seconds) {
    const parsed = parseBoundedInteger(form.approval_ttl_seconds, "approval_ttl_seconds", "审批有效期", 60, 86400);
    if (parsed.error) return { params, error: parsed.error };
    params.approval_ttl_seconds = parsed.value;
  }
  if (form.restricted_field_approval !== previous.restricted_field_approval) {
    params.restricted_field_approval = form.restricted_field_approval;
  }
  if (form.max_pending_per_session.trim() !== previous.max_pending_per_session) {
    const parsed = parseBoundedInteger(form.max_pending_per_session, "max_pending_per_session", "每请求者待审上限", 1, 100);
    if (parsed.error) return { params, error: parsed.error };
    params.max_pending_per_session = parsed.value;
  }
  return { params };
}
