/**
 * Pending-work counter for the "待处理" badge: pending approvals plus failed
 * and partially succeeded jobs. Refreshes every 30 s while connected so
 * expired approvals disappear even without an event burst.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError } from "../core/types/index.ts";
import { connection } from "./connection.ts";

export const ATTENTION_INTERVAL_MS = 30_000;

export interface AttentionState {
  pendingApprovals: number;
  failedJobs: number;
  badgeCount: number;
  loading: boolean;
  error: ApiError | null;
}

export const attention = reactive<AttentionState>({
  pendingApprovals: 0,
  failedJobs: 0,
  badgeCount: 0,
  loading: false,
  error: null,
});

let timer: ReturnType<typeof setInterval> | null = null;
let sequence = 0;

export async function refreshAttention(): Promise<void> {
  if (!connection.server) return;
  const current = ++sequence;
  attention.loading = true;
  attention.error = null;
  try {
    const [approvals, failedJobs, partialJobs] = await Promise.all([
      api.adminApprovalList({ status: "pending", limit: 200 }),
      api.jobsList({ status: "failed", limit: 100 }),
      api.jobsList({ status: "partial", limit: 100 }),
    ]);
    if (current !== sequence || !connection.server) return;
    const pending = Math.min(approvals.approvals.length, 200);
    const failed = Math.min(failedJobs.jobs.length + partialJobs.jobs.length, 200);
    attention.pendingApprovals = pending;
    attention.failedJobs = failed;
    attention.badgeCount = pending + failed;
    attention.error = null;
  } catch (caught) {
    if (current !== sequence || !connection.server) return;
    attention.error = normalizeError(caught);
  } finally {
    if (current === sequence) attention.loading = false;
  }
}

export function startAttention(): void {
  stopAttention();
  void refreshAttention();
  timer = setInterval(() => {
    void refreshAttention();
  }, ATTENTION_INTERVAL_MS);
}

export function stopAttention(): void {
  sequence += 1;
  if (timer !== null) {
    clearInterval(timer);
    timer = null;
  }
  attention.loading = false;
}

export function resetAttention(): void {
  stopAttention();
  attention.pendingApprovals = 0;
  attention.failedJobs = 0;
  attention.badgeCount = 0;
  attention.error = null;
}
