/**
 * Pending-work counter for the "待处理" badge: pending approvals plus failed
 * and partially succeeded jobs. Counts are kept per library and only the
 * active library's badge is shown; switching libraries never aggregates other
 * libraries' pending work. Refreshes every 30 s while connected so expired
 * approvals disappear even without an event burst.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import { getActiveLibraryId, normalizeError } from "../core/transport.ts";
import type { ApiError } from "../core/types/index.ts";
import { libraryContextKey } from "../core/workspace.ts";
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

const entries = new Map<string, AttentionState>();
const sequences = new Map<string, number>();
let activeKey = libraryContextKey(getActiveLibraryId());
let activeLibrary: string | null = getActiveLibraryId();
let timer: ReturnType<typeof setInterval> | null = null;

function blank(): AttentionState {
  return { pendingApprovals: 0, failedJobs: 0, badgeCount: 0, loading: false, error: null };
}

function syncActive(): void {
  const entry = entries.get(activeKey) ?? blank();
  attention.pendingApprovals = entry.pendingApprovals;
  attention.failedJobs = entry.failedJobs;
  attention.badgeCount = entry.badgeCount;
  attention.loading = entry.loading;
  attention.error = entry.error;
}

function updateEntry(key: string, patch: Partial<AttentionState>): void {
  const next: AttentionState = { ...(entries.get(key) ?? blank()), ...patch };
  entries.set(key, next);
  if (key === activeKey) syncActive();
}

export function activateAttentionLibrary(libraryId?: string | null): void {
  activeLibrary = libraryId !== undefined ? libraryId : getActiveLibraryId();
  activeKey = libraryContextKey(activeLibrary);
  syncActive();
}

export async function refreshAttention(libraryId?: string | null): Promise<void> {
  const targetLibrary = libraryId !== undefined ? libraryId : activeLibrary;
  if (!connection.server) return;
  const key = libraryContextKey(targetLibrary);
  const current = (sequences.get(key) ?? 0) + 1;
  sequences.set(key, current);
  updateEntry(key, { loading: true, error: null });
  try {
    const [approvals, failedJobs, partialJobs] = await Promise.all([
      api.adminApprovalList({ status: "pending", limit: 200 }, targetLibrary ?? undefined),
      api.jobsList({ status: "failed", limit: 100 }, targetLibrary ?? undefined),
      api.jobsList({ status: "partial", limit: 100 }, targetLibrary ?? undefined),
    ]);
    if (sequences.get(key) !== current || !connection.server) return;
    const pending = Math.min(approvals.approvals.length, 200);
    const failed = Math.min(failedJobs.jobs.length + partialJobs.jobs.length, 200);
    updateEntry(key, {
      pendingApprovals: pending,
      failedJobs: failed,
      badgeCount: pending + failed,
      loading: false,
      error: null,
    });
  } catch (caught) {
    if (sequences.get(key) !== current || !connection.server) return;
    updateEntry(key, { loading: false, error: normalizeError(caught) });
  }
}

export function startAttention(libraryId?: string | null): void {
  stopAttention();
  if (libraryId !== undefined) activateAttentionLibrary(libraryId);
  void refreshAttention();
  timer = setInterval(() => {
    void refreshAttention();
  }, ATTENTION_INTERVAL_MS);
}

export function stopAttention(): void {
  const key = activeKey;
  sequences.set(key, (sequences.get(key) ?? 0) + 1);
  if (timer !== null) {
    clearInterval(timer);
    timer = null;
  }
  updateEntry(key, { loading: false });
}

/** Clears one library's cached counters or everything when no id is given. */
export function resetAttention(libraryId?: string | null): void {
  if (libraryId === undefined) {
    stopAttention();
    entries.clear();
    sequences.clear();
    activeKey = libraryContextKey(activeLibrary);
    syncActive();
    return;
  }
  const key = libraryContextKey(libraryId);
  sequences.set(key, (sequences.get(key) ?? 0) + 1);
  entries.delete(key);
  if (key === activeKey) syncActive();
}
