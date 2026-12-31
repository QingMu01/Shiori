<script setup lang="ts">
import { computed, onActivated, onDeactivated, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/ui/Badge.vue";
import EmptyState from "../components/ui/EmptyState.vue";
import ErrorNotice from "../components/ui/ErrorNotice.vue";
import ApprovalCard from "../components/inbox/ApprovalCard.vue";
import { api } from "../core/api.ts";
import {
  presentApproval,
  type ApprovalPresentationContext,
} from "../core/approval/approvalPresentation.ts";
import { formatTime, shortId } from "../core/format.ts";
import {
  APPROVAL_ACTION_LABELS,
  APPROVAL_STATUS_LABELS,
  PRINCIPAL_KIND_LABELS,
  label,
} from "../core/labels.ts";
import { getActiveLibraryId, newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type {
  ApiError,
  ApprovalDecideParams,
  ApprovalDecision,
  ApprovalRequester,
  ApprovalStatus,
  ApprovalSummary,
  ApprovalView,
  SessionInfo,
} from "../core/types/index.ts";
import { attention } from "../stores/attention.ts";
import { connection, libraryDisplayName } from "../stores/connection.ts";
import { events } from "../stores/events.ts";
import { INBOX_TABS, navigation } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";
import JobsView from "./JobsView.vue";

const STATUS_TONE: Record<string, "ghost" | "info" | "success" | "warning" | "error" | "neutral"> = {
  pending: "warning",
  approved: "info",
  denied: "error",
  expired: "neutral",
  revoked: "neutral",
  consumed: "success",
};
const APPROVAL_STATUSES: readonly ApprovalStatus[] = [
  "pending",
  "approved",
  "denied",
  "expired",
  "revoked",
  "consumed",
];
const ACTION_OPTIONS = Object.entries(APPROVAL_ACTION_LABELS).map(([value, text]) => ({
  value,
  text,
}));

type ApprovalViewMode = "pending" | "history";

interface PendingItem {
  summary: ApprovalSummary;
  detail?: ApprovalView;
  error?: ApiError;
}

const approvalView = ref<ApprovalViewMode>("pending");
const approvalSessions = ref<SessionInfo[]>([]);
const assetTitles = ref<Record<string, { title?: string }>>({});

// Pending list
const pendingItems = ref<PendingItem[]>([]);
const pendingFailed = ref<ApprovalView[]>([]);
const pendingNextCursor = ref<string | undefined>(undefined);
const pendingHasMore = ref(false);
const pendingLoading = ref(false);
const pendingMoreLoading = ref(false);
const pendingError = ref<ApiError | null>(null);
let pendingSeq = 0;

// History list
const historyStatus = ref<"" | ApprovalStatus>("");
const historyAction = ref("");
const historySummaries = ref<ApprovalSummary[]>([]);
const historyNextCursor = ref<string | undefined>(undefined);
const historyHasMore = ref(false);
const historyLoading = ref(false);
const historyError = ref<ApiError | null>(null);
let historySeq = 0;

// Selected history detail
const selectedId = ref<string | null>(null);
const selectedDetail = ref<ApprovalView | null>(null);
const selectedLoading = ref(false);
const selectedError = ref<ApiError | null>(null);
let detailSeq = 0;

const busyApprovals = reactive(new Set<string>());
const actionErrors = reactive<Record<string, ApiError>>({});

const viewActive = ref(true);
const libraryId = () => getActiveLibraryId() ?? undefined;
const currentLibraryLabel = computed(() => {
  const name = connection.activeLibraryName?.trim();
  const alias = connection.activeLibraryAlias?.trim();
  if (name && alias) return `${name}（${alias}）`;
  return name || alias || libraryDisplayName.value;
});

const presentationContext = computed<ApprovalPresentationContext>(() => ({
  sessions: approvalSessions.value,
  assets: assetTitles.value,
}));

const pendingCards = computed<ApprovalView[]>(() => {
  const cards: ApprovalView[] = [];
  const seen = new Set<string>();
  for (const detail of pendingFailed.value) {
    if (seen.has(detail.approval_id)) continue;
    seen.add(detail.approval_id);
    cards.push(detail);
  }
  for (const item of pendingItems.value) {
    if (!item.detail) continue;
    if (seen.has(item.detail.approval_id)) continue;
    seen.add(item.detail.approval_id);
    cards.push(item.detail);
  }
  return cards;
});

const pendingFailures = computed(() =>
  pendingItems.value.flatMap((item) =>
    item.detail || !item.error ? [] : [{ summary: item.summary, error: item.error }],
  ),
);

const selectedCard = computed<ApprovalView | null>(() =>
  selectedDetail.value && selectedDetail.value.approval_id === selectedId.value
    ? selectedDetail.value
    : null,
);

async function mapLimit<T, R>(
  items: readonly T[],
  limit: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  const results: R[] = new Array(items.length);
  let index = 0;
  async function run(): Promise<void> {
    while (true) {
      const current = index;
      index += 1;
      if (current >= items.length) return;
      results[current] = await worker(items[current]);
    }
  }
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, () => run()));
  return results;
}

function collectAssetIds(approval: ApprovalView): string[] {
  const ids = new Set<string>();
  const params = approval.params;
  if (typeof params.asset_id === "string" && params.asset_id.trim()) {
    ids.add(params.asset_id.trim());
  }
  if (Array.isArray(params.items)) {
    for (const item of params.items) {
      if (typeof item !== "object" || item === null || Array.isArray(item)) continue;
      const assetId = (item as Record<string, unknown>).asset_id;
      if (typeof assetId === "string" && assetId.trim()) ids.add(assetId.trim());
    }
  }
  return [...ids];
}

async function loadAssetTitles(ids: readonly string[]): Promise<void> {
  const unique = [...new Set(ids.filter(Boolean))];
  if (unique.length === 0) return;
  const next: Record<string, { title?: string }> = {};
  for (let index = 0; index < unique.length; index += 100) {
    const chunk = unique.slice(index, index + 100);
    try {
      const result = await api.assetsGet(
        {
          items: chunk.map((asset_id) => ({ asset_id })),
          include_suggestions: false,
        },
        libraryId(),
      );
      for (const item of result.items) {
        if (!item.ok || !item.asset) continue;
        const title = item.asset.metadata?.fields?.title?.trim();
        next[item.asset_id] = title ? { title } : {};
      }
    } catch {
      // Best-effort context enrichment; missing titles fall back to short IDs.
    }
  }
  assetTitles.value = { ...assetTitles.value, ...next };
}

async function loadApprovalSessions(): Promise<void> {
  try {
    const result = await api.adminSessionList({ include_revoked: true }, libraryId());
    approvalSessions.value = result.sessions;
  } catch {
    // Requester labels fall back to the principal id carried by the approval.
  }
}

async function loadPending(reset = true): Promise<void> {
  if (!reset && (pendingMoreLoading.value || !pendingHasMore.value || !pendingNextCursor.value)) {
    return;
  }
  const current = ++pendingSeq;
  if (reset) {
    pendingLoading.value = true;
    pendingError.value = null;
  } else {
    pendingMoreLoading.value = true;
  }
  try {
    const result = await api.adminApprovalList(
      {
        status: "pending",
        limit: 50,
        ...(reset ? {} : { cursor: pendingNextCursor.value }),
      },
      libraryId(),
    );
    if (current !== pendingSeq) return;
    const fetched = await mapLimit(result.approvals, 6, async (summary) => {
      try {
        const detail = await api.adminApprovalGet(summary.approval_id, libraryId());
        return { summary, detail } as PendingItem;
      } catch (caught) {
        return { summary, error: normalizeError(caught) } as PendingItem;
      }
    });
    if (current !== pendingSeq) return;
    if (reset) {
      pendingItems.value = fetched;
    } else {
      const known = new Set(pendingItems.value.map((item) => item.summary.approval_id));
      pendingItems.value = [
        ...pendingItems.value,
        ...fetched.filter((item) => !known.has(item.summary.approval_id)),
      ];
    }
    pendingNextCursor.value = result.next_cursor;
    pendingHasMore.value = result.has_more;
    const assetIds = fetched.flatMap((entry) =>
      entry.detail ? collectAssetIds(entry.detail) : [],
    );
    await loadAssetTitles(assetIds);
  } catch (caught) {
    if (current === pendingSeq && reset) pendingError.value = normalizeError(caught);
  } finally {
    if (current === pendingSeq) {
      pendingLoading.value = false;
      pendingMoreLoading.value = false;
    }
  }
}

function historyParams(cursor?: string): Record<string, unknown> {
  const params: Record<string, unknown> = { limit: 50 };
  if (historyStatus.value) params.status = historyStatus.value;
  if (historyAction.value) params.action = historyAction.value;
  if (cursor) params.cursor = cursor;
  return params;
}

async function loadHistory(reset: boolean): Promise<void> {
  if (!reset && (historyLoading.value || !historyHasMore.value)) return;
  const current = ++historySeq;
  historyLoading.value = true;
  if (reset) historyError.value = null;
  const cursor = reset ? undefined : historyNextCursor.value;
  try {
    const result = await api.adminApprovalList(historyParams(cursor), libraryId());
    if (current !== historySeq) return;
    historySummaries.value = reset ? result.approvals : [...historySummaries.value, ...result.approvals];
    historyNextCursor.value = result.next_cursor;
    historyHasMore.value = result.has_more;
  } catch (caught) {
    if (current === historySeq) historyError.value = normalizeError(caught);
  } finally {
    if (current === historySeq) historyLoading.value = false;
  }
}

function clearSelection(): void {
  detailSeq += 1;
  selectedId.value = null;
  selectedDetail.value = null;
  selectedError.value = null;
  selectedLoading.value = false;
}

async function openHistoryDetail(approvalId: string): Promise<void> {
  selectedId.value = approvalId;
  const current = ++detailSeq;
  selectedLoading.value = true;
  selectedError.value = null;
  selectedDetail.value = null;
  delete actionErrors[approvalId];
  try {
    const detail = await api.adminApprovalGet(approvalId, libraryId());
    if (current !== detailSeq || selectedId.value !== approvalId) return;
    selectedDetail.value = detail;
    void loadAssetTitles(collectAssetIds(detail));
  } catch (caught) {
    if (current === detailSeq && selectedId.value === approvalId) {
      selectedError.value = normalizeError(caught);
    }
  } finally {
    if (current === detailSeq && selectedId.value === approvalId) selectedLoading.value = false;
  }
}

async function refreshSelectedDetail(keepVisible = false): Promise<void> {
  const approvalId = selectedId.value;
  if (!approvalId) return;
  const current = ++detailSeq;
  selectedLoading.value = true;
  selectedError.value = null;
  if (!keepVisible) selectedDetail.value = null;
  try {
    const detail = await api.adminApprovalGet(approvalId, libraryId());
    if (current !== detailSeq || selectedId.value !== approvalId) return;
    selectedDetail.value = detail;
    void loadAssetTitles(collectAssetIds(detail));
  } catch (caught) {
    if (current === detailSeq && selectedId.value === approvalId) {
      selectedError.value = normalizeError(caught);
    }
  } finally {
    if (current === detailSeq && selectedId.value === approvalId) selectedLoading.value = false;
  }
}

function closeDetail(): void {
  clearSelection();
}

async function refreshAfterAction(): Promise<void> {
  if (approvalView.value === "pending") {
    await loadPending();
  } else {
    await loadHistory(true);
    if (selectedId.value) await refreshSelectedDetail(true);
  }
}

async function refreshAll(): Promise<void> {
  await loadApprovalSessions();
  if (approvalView.value === "pending") await loadPending();
  else {
    await loadHistory(true);
    if (selectedId.value) await refreshSelectedDetail(true);
  }
}

function refreshCurrentView(): void {
  if (approvalView.value === "pending") void loadPending();
  else {
    void loadHistory(true);
    if (selectedId.value) void refreshSelectedDetail(true);
  }
}

function resetLibrarySelection(): void {
  clearSelection();
  pendingItems.value = [];
  pendingFailed.value = [];
  pendingNextCursor.value = undefined;
  pendingHasMore.value = false;
  pendingError.value = null;
  historySummaries.value = [];
  historyNextCursor.value = undefined;
  historyHasMore.value = false;
  historyError.value = null;
  approvalSessions.value = [];
  assetTitles.value = {};
}

onMounted(() => {
  viewActive.value = true;
  void loadApprovalSessions();
  if (navigation.inboxTab === "approvals") {
    if (approvalView.value === "pending") void loadPending();
    else void loadHistory(true);
  }
});

onActivated(() => {
  viewActive.value = true;
});

onDeactivated(() => {
  viewActive.value = false;
});

watch(
  () => connection.activeLibraryId,
  () => {
    clearSelection();
    resetLibrarySelection();
    if (!viewActive.value) return;
    void loadApprovalSessions();
    if (navigation.inboxTab === "approvals") refreshCurrentView();
  },
);

watch(
  () => events.approvals,
  () => {
    if (!viewActive.value || navigation.inboxTab !== "approvals") return;
    refreshCurrentView();
  },
);

watch(
  () => events.sessions,
  () => {
    if (viewActive.value) void loadApprovalSessions();
  },
);

watch(
  () => navigation.inboxTab,
  (tab) => {
    if (!viewActive.value || tab !== "approvals") return;
    void loadApprovalSessions();
    refreshCurrentView();
  },
);

watch(
  () => navigation.active,
  (view) => {
    if (!viewActive.value) return;
    if (view === "inbox" && navigation.inboxTab === "approvals") refreshCurrentView();
  },
);

watch(approvalView, (view) => {
  if (navigation.inboxTab !== "approvals") return;
  if (view === "pending") {
    void loadPending();
  } else {
    void loadHistory(true);
    if (selectedId.value) void refreshSelectedDetail(true);
  }
});

watch([historyStatus, historyAction], () => {
  clearSelection();
  if (approvalView.value === "history") void loadHistory(true);
});

function presentationFor(approval: ApprovalView) {
  return presentApproval(approval, presentationContext.value);
}

function requesterText(requester: ApprovalRequester): string {
  if (requester.kind === "admin") return "管理员";
  const session = approvalSessions.value.find((item) => item.session_id === requester.session_id);
  const name =
    session?.principal.display_name?.trim() || session?.principal.id?.trim() || requester.principal_id;
  const kind = label(PRINCIPAL_KIND_LABELS, requester.kind) || "请求者";
  return name ? `${kind}「${name}」` : kind;
}

function updatePendingDetail(detail: ApprovalView): void {
  const entry = pendingItems.value.find((item) => item.summary.approval_id === detail.approval_id);
  if (entry) {
    entry.detail = detail;
    entry.error = undefined;
  }
}

function upsertSticky(detail: ApprovalView): void {
  const index = pendingFailed.value.findIndex((item) => item.approval_id === detail.approval_id);
  if (detail.status === "approved") {
    if (index >= 0) pendingFailed.value.splice(index, 1, detail);
    else pendingFailed.value = [detail, ...pendingFailed.value];
  } else if (index >= 0) {
    pendingFailed.value.splice(index, 1);
  }
}

function removeSticky(approvalId: string): void {
  const index = pendingFailed.value.findIndex((item) => item.approval_id === approvalId);
  if (index >= 0) pendingFailed.value.splice(index, 1);
}

async function fetchDetailQuiet(approvalId: string): Promise<ApprovalView | null> {
  try {
    return await api.adminApprovalGet(approvalId, libraryId());
  } catch {
    return null;
  }
}

async function onDecide(
  approval: ApprovalView,
  decision: ApprovalDecision,
  reason?: string,
): Promise<void> {
  const id = approval.approval_id;
  if (busyApprovals.has(id)) return;
  busyApprovals.add(id);
  delete actionErrors[id];
  try {
    const params: ApprovalDecideParams = { approval_id: id, decision };
    if (reason?.trim()) params.reason = reason.trim();
    await api.adminApprovalDecide(
      params,
      newIdempotencyKey("admin.approval.decide"),
      libraryId(),
    );
    if (decision === "deny") {
      notify({ kind: "success", title: "审批已拒绝" });
      removeSticky(id);
      await refreshAfterAction();
      return;
    }
    const presentation = presentApproval(approval, presentationContext.value);
    if (presentation.executeMode === "requester") {
      notify({ kind: "success", title: "已批准，等待 AI 重试" });
      await refreshAfterAction();
      return;
    }
    try {
      await api.adminApprovalExecute(
        { approval_id: id },
        newIdempotencyKey("admin.approval.execute"),
        libraryId(),
      );
      notify({ kind: "success", title: "审批已批准并执行" });
      removeSticky(id);
      await refreshAfterAction();
    } catch (caught) {
      const apiError = normalizeError(caught);
      notifyError("执行审批失败", caught);
      const fresh = await fetchDetailQuiet(id);
      const updated: ApprovalView = fresh ?? {
        ...approval,
        status: "approved",
        execution_error: apiError,
      };
      const keepSticky =
        approvalView.value === "pending" ||
        pendingFailed.value.some((item) => item.approval_id === id);
      if (updated.status === "approved" && keepSticky) upsertSticky(updated);
      else removeSticky(id);
      if (approvalView.value === "pending") {
        updatePendingDetail(updated);
        await loadPending();
      } else {
        await loadHistory(true);
        if (selectedId.value === id) selectedDetail.value = updated;
      }
    }
  } catch (caught) {
    actionErrors[id] = normalizeError(caught);
    notifyError("审批决定失败", caught);
    const fresh = await fetchDetailQuiet(id);
    if (fresh) {
      updatePendingDetail(fresh);
      removeSticky(id);
    }
    if (approvalView.value === "pending") {
      await loadPending();
    } else {
      await loadHistory(true);
      if (selectedId.value === id && fresh) selectedDetail.value = fresh;
    }
  } finally {
    busyApprovals.delete(id);
  }
}

async function onExecute(approval: ApprovalView): Promise<void> {
  const id = approval.approval_id;
  if (busyApprovals.has(id)) return;
  busyApprovals.add(id);
  delete actionErrors[id];
  try {
    await api.adminApprovalExecute(
      { approval_id: id },
      newIdempotencyKey("admin.approval.execute"),
      libraryId(),
    );
    notify({ kind: "success", title: "审批动作已执行" });
    removeSticky(id);
    await refreshAfterAction();
  } catch (caught) {
    notifyError("执行审批失败", caught);
    const fresh = await fetchDetailQuiet(id);
    const updated: ApprovalView = fresh ?? {
      ...approval,
      execution_error: normalizeError(caught),
    };
    const keepSticky =
      approvalView.value === "pending" ||
      pendingFailed.value.some((item) => item.approval_id === id);
    if (updated.status === "approved" && keepSticky) upsertSticky(updated);
    else removeSticky(id);
    if (approvalView.value === "pending") {
      updatePendingDetail(updated);
      await loadPending();
    } else {
      await loadHistory(true);
      if (selectedId.value === id) selectedDetail.value = updated;
    }
  } finally {
    busyApprovals.delete(id);
  }
}

async function onRevoke(approval: ApprovalView, reason?: string): Promise<void> {
  const id = approval.approval_id;
  if (busyApprovals.has(id)) return;
  busyApprovals.add(id);
  delete actionErrors[id];
  try {
    const params: { approval_id: string; reason?: string } = { approval_id: id };
    if (reason?.trim()) params.reason = reason.trim();
    await api.adminApprovalRevoke(
      params,
      newIdempotencyKey("admin.approval.revoke"),
      libraryId(),
    );
    notify({ kind: "success", title: "审批已撤销" });
    removeSticky(id);
    await refreshAfterAction();
  } catch (caught) {
    actionErrors[id] = normalizeError(caught);
    notifyError("撤销审批失败", caught);
    const fresh = await fetchDetailQuiet(id);
    if (fresh) {
      updatePendingDetail(fresh);
      if (fresh.status !== "approved") removeSticky(id);
    }
    if (approvalView.value === "pending") {
      await loadPending();
    } else {
      await loadHistory(true);
      if (selectedId.value === id && fresh) selectedDetail.value = fresh;
    }
  } finally {
    busyApprovals.delete(id);
  }
}

function cardDecide(
  approval: ApprovalView | null | undefined,
  decision: ApprovalDecision,
  reason?: string,
): void {
  if (!approval) return;
  void onDecide(approval, decision, reason);
}

function cardExecute(approval: ApprovalView | null | undefined): void {
  if (!approval) return;
  void onExecute(approval);
}

function cardRevoke(approval: ApprovalView | null | undefined, reason?: string): void {
  if (!approval) return;
  void onRevoke(approval, reason);
}
</script>

<template>
  <div class="mx-auto flex min-w-0 max-w-6xl flex-col gap-4">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div role="tablist" class="tabs tabs-box w-fit">
        <button
          v-for="tab in INBOX_TABS"
          :key="tab.id"
          type="button"
          role="tab"
          class="tab"
          :class="{ 'tab-active': navigation.inboxTab === tab.id }"
          :aria-selected="navigation.inboxTab === tab.id"
          @click="navigation.inboxTab = tab.id"
        >
          {{ tab.label }}
          <span
            v-if="tab.id === 'approvals' && attention.pendingApprovals > 0"
            class="badge badge-warning badge-xs ml-1"
          >
            {{ attention.pendingApprovals }}
          </span>
          <span
            v-if="tab.id === 'jobs' && attention.failedJobs > 0"
            class="badge badge-error badge-xs ml-1"
          >
            {{ attention.failedJobs }}
          </span>
        </button>
      </div>
      <span class="text-xs text-base-content/60" title="待处理仅显示当前活动素材库的审批与任务">
        当前素材库：{{ currentLibraryLabel }}
      </span>
    </div>

    <div v-if="navigation.inboxTab === 'approvals'" class="flex min-w-0 flex-col gap-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="join">
          <button
            type="button"
            class="btn btn-sm join-item"
            :class="approvalView === 'pending' ? 'btn-primary' : 'btn-ghost'"
            :aria-pressed="approvalView === 'pending'"
            @click="approvalView = 'pending'"
          >
            待审批
            <span
              v-if="attention.pendingApprovals > 0"
              class="badge badge-warning badge-xs ml-1"
            >
              {{ attention.pendingApprovals }}
            </span>
          </button>
          <button
            type="button"
            class="btn btn-sm join-item"
            :class="approvalView === 'history' ? 'btn-primary' : 'btn-ghost'"
            :aria-pressed="approvalView === 'history'"
            @click="approvalView = 'history'"
          >
            历史记录
          </button>
        </div>
        <button
          type="button"
          class="btn btn-ghost btn-sm"
          :disabled="approvalView === 'pending' ? pendingLoading : historyLoading"
          @click="refreshAll"
        >
          刷新
        </button>
      </div>

      <template v-if="approvalView === 'pending'">
        <ErrorNotice v-if="pendingError" :error="pendingError" title="读取待审批列表失败" />

        <div
          v-if="pendingLoading && pendingCards.length === 0 && pendingFailures.length === 0"
          class="flex items-center gap-2 text-sm text-base-content/60"
        >
          <span class="loading loading-spinner loading-sm"></span>
          正在读取待审批请求…
        </div>

        <EmptyState
          v-else-if="pendingCards.length === 0 && pendingFailures.length === 0"
          title="没有待处理的审批"
          description="当 AI 请求提升权限、写入受限字段、批量删除或导出授权时，会出现在这里等待你确认。"
        />

        <div v-else class="grid gap-3 xl:grid-cols-2">
          <ApprovalCard
            v-for="approval in pendingCards"
            :key="approval.approval_id"
            :approval="approval"
            :presentation="presentationFor(approval)"
            :busy="busyApprovals.has(approval.approval_id)"
            :error="actionErrors[approval.approval_id]"
            @decide="(decision, reason) => cardDecide(approval, decision, reason)"
            @execute="cardExecute(approval)"
            @revoke="(reason) => cardRevoke(approval, reason)"
          />
          <section
            v-for="entry in pendingFailures"
            :key="entry.summary.approval_id"
            class="card bg-base-100 shadow-sm"
          >
            <div class="card-body gap-2 p-4">
              <div class="flex flex-wrap items-center gap-2">
                <Badge text="待审批" tone="warning" />
                <span class="text-sm font-medium">
                  {{ label(APPROVAL_ACTION_LABELS, entry.summary.action) }}
                </span>
              </div>
              <div class="text-xs text-base-content/60">
                请求者：{{ requesterText(entry.summary.requester) }}
              </div>
              <ErrorNotice :error="entry.error" title="读取审批详情失败" compact />
              <div>
                <button type="button" class="btn btn-ghost btn-xs" @click="loadPending()">
                  重试读取
                </button>
              </div>
            </div>
          </section>
        </div>
        <div
          v-if="pendingHasMore && pendingCards.length > 0"
          class="flex justify-center"
        >
          <button
            type="button"
            class="btn btn-outline btn-sm"
            :disabled="pendingMoreLoading"
            @click="loadPending(false)"
          >
            <span v-if="pendingMoreLoading" class="loading loading-spinner loading-xs"></span>
            {{ pendingMoreLoading ? "加载中…" : "加载更多待审批" }}
          </button>
        </div>
      </template>

      <template v-else>
        <section class="card bg-base-100 shadow-sm">
          <div class="card-body gap-3 p-4">
            <div class="flex flex-wrap items-center gap-2 text-sm">
              <label class="flex items-center gap-1 whitespace-nowrap">
                状态
                <select v-model="historyStatus" class="select select-sm">
                  <option value="">全部</option>
                  <option v-for="status in APPROVAL_STATUSES" :key="status" :value="status">
                    {{ label(APPROVAL_STATUS_LABELS, status) }}
                  </option>
                </select>
              </label>
              <label class="flex items-center gap-1 whitespace-nowrap">
                动作
                <select v-model="historyAction" class="select select-sm">
                  <option value="">全部</option>
                  <option v-for="action in ACTION_OPTIONS" :key="action.value" :value="action.value">
                    {{ action.text }}
                  </option>
                </select>
              </label>
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="historyLoading"
                @click="loadHistory(true)"
              >
                刷新列表
              </button>
            </div>
            <ErrorNotice v-if="historyError" :error="historyError" title="读取历史审批失败" />
            <div class="overflow-x-auto">
              <table class="table table-sm">
                <thead>
                  <tr>
                    <th>审批</th>
                    <th>动作</th>
                    <th>状态</th>
                    <th>请求者</th>
                    <th>创建 / 过期</th>
                  </tr>
                </thead>
                <tbody>
                  <tr v-if="historySummaries.length === 0 && !historyLoading">
                    <td colspan="5" class="text-center text-base-content/60">
                      没有符合条件的审批记录。
                    </td>
                  </tr>
                  <tr
                    v-for="item in historySummaries"
                    :key="item.approval_id"
                    class="cursor-pointer hover"
                    :class="{ 'bg-base-200': item.approval_id === selectedId }"
                    @click="openHistoryDetail(item.approval_id)"
                  >
                    <td class="font-mono text-xs" :title="item.approval_id">
                      {{ shortId(item.approval_id) }}
                    </td>
                    <td class="text-xs">{{ label(APPROVAL_ACTION_LABELS, item.action) }}</td>
                    <td>
                      <Badge
                        :text="label(APPROVAL_STATUS_LABELS, item.status)"
                        :tone="STATUS_TONE[item.status] ?? 'neutral'"
                      />
                    </td>
                    <td class="text-xs">{{ requesterText(item.requester) }}</td>
                    <td class="text-xs whitespace-nowrap">
                      {{ formatTime(item.created_at) }}<br />{{ formatTime(item.expires_at) }}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
            <div class="flex items-center justify-between text-xs text-base-content/60">
              <span>已加载 {{ historySummaries.length }} 条</span>
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="!historyHasMore || historyLoading"
                @click="loadHistory(false)"
              >
                <span v-if="historyLoading" class="loading loading-spinner loading-xs"></span>
                加载更多
              </button>
            </div>
          </div>
        </section>

        <section v-if="selectedId" class="card bg-base-100 shadow-sm">
          <div class="card-body gap-3 p-4">
            <div class="flex items-center justify-between gap-2">
              <h3 class="text-base font-semibold">审批详情</h3>
              <button type="button" class="btn btn-ghost btn-xs" @click="closeDetail">
                关闭详情
              </button>
            </div>
            <div
              v-if="selectedLoading && !selectedCard"
              class="flex items-center gap-2 text-sm text-base-content/60"
            >
              <span class="loading loading-spinner loading-sm"></span>
              正在读取审批详情…
            </div>
            <ErrorNotice v-if="selectedError" :error="selectedError" title="读取审批详情失败" />
            <template v-if="selectedCard">
              <ApprovalCard
                :approval="selectedCard"
                :presentation="presentationFor(selectedCard)"
                :busy="busyApprovals.has(selectedCard.approval_id)"
                :error="actionErrors[selectedCard.approval_id]"
                @decide="(decision, reason) => cardDecide(selectedCard, decision, reason)"
                @execute="cardExecute(selectedCard)"
                @revoke="(reason) => cardRevoke(selectedCard, reason)"
              />
            </template>
          </div>
        </section>
      </template>
    </div>

    <JobsView v-else />
  </div>
</template>
