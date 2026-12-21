<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";

import Badge from "../components/Badge.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import JsonDetails from "../components/JsonDetails.vue";
import { api } from "../core/api.ts";
import {
  canDecideApproval,
  canExecuteApproval,
  canRevokeApproval,
  isExecutableApprovalAction,
} from "../core/approval.ts";
import { formatTime, jsonText, shortId } from "../core/format.ts";
import {
  APPROVAL_ACTION_LABELS,
  APPROVAL_DECISION_LABELS,
  APPROVAL_STATUS_LABELS,
  PRINCIPAL_KIND_LABELS,
  label,
} from "../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type {
  ApiError,
  ApprovalDecideParams,
  ApprovalExecuteResult,
  ApprovalListParams,
  ApprovalRevokeParams,
  ApprovalStatus,
  ApprovalSummary,
  ApprovalView,
} from "../core/types.ts";
import { events } from "../stores/events.ts";
import { notify, notifyError } from "../stores/notice.ts";

const STATUS_TONE: Record<string, "ghost" | "info" | "success" | "warning" | "error" | "neutral"> = {
  pending: "warning",
  approved: "info",
  denied: "error",
  expired: "neutral",
  revoked: "neutral",
  consumed: "success",
};
const APPROVAL_STATUSES = ["pending", "approved", "denied", "expired", "revoked", "consumed"] as const;
const ACTION_OPTIONS = [
  "session.set_tier",
  "session.grant_output_root",
  "session.revoke_output_root",
  "output_root.add",
  "output_root.remove",
  "admin.retention.purge",
  "assets.trash",
  "assets.update_metadata",
  "assets.revert_metadata",
] as const;
const ACTIONS = [...new Set(ACTION_OPTIONS)];

const statusFilter = ref<"" | ApprovalStatus>("");
const actionFilter = ref("");
const approvals = ref<ApprovalSummary[]>([]);
const nextCursor = ref<string | undefined>(undefined);
const hasMore = ref(false);
const listLoading = ref(false);
const listError = ref<ApiError | null>(null);
let listSequence = 0;

const selectedId = ref<string | null>(null);
const detail = ref<ApprovalView | null>(null);
const detailLoading = ref(false);
const detailError = ref<ApiError | null>(null);
const reason = ref("");
const busy = ref(false);
const actionError = ref<ApiError | null>(null);
const lastExecuteResult = ref<ApprovalExecuteResult | null>(null);
type ConfirmKind = "execute" | "revoke" | null;
const confirm = ref<ConfirmKind>(null);

function listParams(cursor?: string): ApprovalListParams {
  const params: ApprovalListParams = { limit: 50 };
  if (statusFilter.value) params.status = statusFilter.value;
  if (actionFilter.value) params.action = actionFilter.value;
  if (cursor) params.cursor = cursor;
  return params;
}

async function loadList(reset: boolean): Promise<void> {
  if (!reset && (listLoading.value || !hasMore.value)) return;
  const current = ++listSequence;
  listLoading.value = true;
  if (reset) listError.value = null;
  const cursor = reset ? undefined : nextCursor.value;
  try {
    const result = await api.adminApprovalList(listParams(cursor));
    if (current !== listSequence) return;
    approvals.value = reset ? result.approvals : [...approvals.value, ...result.approvals];
    nextCursor.value = result.next_cursor;
    hasMore.value = result.has_more;
  } catch (caught) {
    if (current === listSequence) listError.value = normalizeError(caught);
  } finally {
    if (current === listSequence) listLoading.value = false;
  }
}

async function fetchDetail(approvalId: string): Promise<void> {
  detailLoading.value = true;
  detailError.value = null;
  try {
    const result = await api.adminApprovalGet(approvalId);
    if (selectedId.value === approvalId) detail.value = result;
  } catch (caught) {
    if (selectedId.value === approvalId) {
      detail.value = null;
      detailError.value = normalizeError(caught);
    }
  } finally {
    if (selectedId.value === approvalId) detailLoading.value = false;
  }
}

function openApproval(approvalId: string): void {
  selectedId.value = approvalId;
  detail.value = null;
  actionError.value = null;
  lastExecuteResult.value = null;
  reason.value = "";
  void fetchDetail(approvalId);
}

async function refreshAfterMutation(): Promise<void> {
  await loadList(true);
  if (selectedId.value) await fetchDetail(selectedId.value);
}

onMounted(() => {
  void loadList(true);
});

watch([statusFilter, actionFilter], () => void loadList(true));

watch(
  () => events.approvals,
  () => {
    void loadList(true);
    if (selectedId.value) void fetchDetail(selectedId.value);
  },
);

const canDecide = computed(() => (detail.value ? canDecideApproval(detail.value.status) : false));
const canExecute = computed(() => (detail.value ? canExecuteApproval(detail.value.status, detail.value.action) : false));
const canRevoke = computed(() => (detail.value ? canRevokeApproval(detail.value.status) : false));
const executableAction = computed(() => (detail.value ? isExecutableApprovalAction(detail.value.action) : false));

const confirmText = computed(() => {
  if (confirm.value === "execute") {
    return {
      title: "执行审批动作",
      message: "Core 会按当前状态重新检查会话、授权、目标资源与预览摘要；若与审批时的预览不一致将拒绝执行并记录执行错误。确定执行吗？",
      label: "执行",
      danger: false,
    };
  }
  if (confirm.value === "revoke") {
    return {
      title: "撤销审批",
      message: "撤销后该审批不能再批准、执行或重试；已消耗的审批不能被撤销。确定撤销吗？",
      label: "撤销",
      danger: true,
    };
  }
  return null;
});

function statusTone(status: string): "ghost" | "info" | "success" | "warning" | "error" | "neutral" {
  return STATUS_TONE[status] ?? "neutral";
}

function requesterText(detailValue: ApprovalView | ApprovalSummary): string {
  const requester = detailValue.requester;
  const kind = label(PRINCIPAL_KIND_LABELS, requester.kind) || requester.kind;
  const session = requester.session_id ? ` · 会话 ${shortId(requester.session_id)}` : "";
  return `${kind}:${requester.principal_id}${session}`;
}

function principalText(value: unknown): string {
  if (value === undefined || value === null) return "—";
  if (typeof value === "string" || typeof value === "number") return String(value);
  if (typeof value === "object" && !Array.isArray(value)) {
    const object = value as Record<string, unknown>;
    const id = object.principal_id ?? object.id ?? object.display_name;
    if (typeof object.kind === "string") {
      return typeof id === "string" || typeof id === "number" ? `${object.kind}:${id}` : object.kind;
    }
    if (typeof id === "string" || typeof id === "number") return String(id);
    return jsonText(value);
  }
  return jsonText(value);
}

async function decide(decision: "approve" | "deny"): Promise<void> {
  const current = detail.value;
  if (!current) return;
  busy.value = true;
  actionError.value = null;
  lastExecuteResult.value = null;
  const params: ApprovalDecideParams = { approval_id: current.approval_id, decision };
  const trimmed = reason.value.trim();
  if (trimmed) params.reason = trimmed;
  try {
    await api.adminApprovalDecide(params, newIdempotencyKey("admin.approval.decide"));
    notify({ kind: "success", title: decision === "approve" ? "审批已批准" : "审批已拒绝" });
    reason.value = "";
    await refreshAfterMutation();
  } catch (caught) {
    actionError.value = normalizeError(caught);
    notifyError("审批决定失败", caught);
    if (selectedId.value) await fetchDetail(selectedId.value);
  } finally {
    busy.value = false;
  }
}

function requestExecute(): void {
  if (!detail.value) return;
  confirm.value = "execute";
}

async function executeConfirmed(): Promise<void> {
  confirm.value = null;
  const current = detail.value;
  if (!current) return;
  busy.value = true;
  actionError.value = null;
  lastExecuteResult.value = null;
  try {
    const result = await api.adminApprovalExecute(
      { approval_id: current.approval_id },
      newIdempotencyKey("admin.approval.execute"),
    );
    lastExecuteResult.value = result;
    notify({ kind: "success", title: "审批动作已执行" });
    await refreshAfterMutation();
  } catch (caught) {
    actionError.value = normalizeError(caught);
    notifyError("执行审批失败", caught);
    if (selectedId.value) await fetchDetail(selectedId.value);
  } finally {
    busy.value = false;
  }
}

function requestRevoke(): void {
  if (!detail.value) return;
  confirm.value = "revoke";
}

function confirmAction(): void {
  if (confirm.value === "execute") {
    void executeConfirmed();
  } else if (confirm.value === "revoke") {
    void revokeConfirmed();
  }
}

async function revokeConfirmed(): Promise<void> {
  confirm.value = null;
  const current = detail.value;
  if (!current) return;
  busy.value = true;
  actionError.value = null;
  lastExecuteResult.value = null;
  const params: ApprovalRevokeParams = { approval_id: current.approval_id };
  const trimmed = reason.value.trim();
  if (trimmed) params.reason = trimmed;
  try {
    await api.adminApprovalRevoke(params, newIdempotencyKey("admin.approval.revoke"));
    notify({ kind: "success", title: "审批已撤销" });
    reason.value = "";
    await refreshAfterMutation();
  } catch (caught) {
    actionError.value = normalizeError(caught);
    notifyError("撤销审批失败", caught);
    if (selectedId.value) await fetchDetail(selectedId.value);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">审批列表</h2>
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <label class="flex items-center gap-1 whitespace-nowrap">
            状态
            <select v-model="statusFilter" class="select select-sm">
              <option value="">全部</option>
              <option v-for="status in APPROVAL_STATUSES" :key="status" :value="status">
                {{ label(APPROVAL_STATUS_LABELS, status) }}
              </option>
            </select>
          </label>
          <label class="flex items-center gap-1 whitespace-nowrap">
            动作
            <select v-model="actionFilter" class="select select-sm">
              <option value="">全部</option>
              <option v-for="action in ACTIONS" :key="action" :value="action">
                {{ label(APPROVAL_ACTION_LABELS, action) }}（{{ action }}）
              </option>
            </select>
          </label>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="listLoading" @click="loadList(true)">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          所有 <code class="rounded bg-base-200 px-1">admin.approval.*</code> 仅管理员通道可调用；数据会话只能提交请求或在拒绝后携带
          <code class="rounded bg-base-200 px-1">approval_id</code> 重试绑定操作，不能批准、执行或撤销自身审批。
        </div>
        <ErrorNotice v-if="listError" :error="listError" title="读取审批列表失败" />
        <div class="overflow-auto">
          <table class="table table-sm table-pin-header">
            <thead>
              <tr>
                <th>审批</th>
                <th>动作</th>
                <th>状态</th>
                <th>请求者</th>
                <th>目标会话</th>
                <th>创建 / 过期</th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="approvals.length === 0 && !listLoading">
                <td colspan="6" class="text-center text-base-content/60">没有符合条件的审批。</td>
              </tr>
              <tr
                v-for="item in approvals"
                :key="item.approval_id"
                class="hover cursor-pointer"
                :class="{ 'bg-base-200': item.approval_id === selectedId }"
                @click="openApproval(item.approval_id)"
              >
                <td class="font-mono text-xs" :title="item.approval_id">{{ shortId(item.approval_id) }}</td>
                <td class="text-xs">
                  <div>{{ label(APPROVAL_ACTION_LABELS, item.action) }}</div>
                  <div class="font-mono text-base-content/60">{{ item.action }}</div>
                </td>
                <td><Badge :text="label(APPROVAL_STATUS_LABELS, item.status)" :tone="statusTone(item.status)" /></td>
                <td class="text-xs">{{ requesterText(item) }}</td>
                <td class="font-mono text-xs">{{ item.target_session_id ? shortId(item.target_session_id) : "—" }}</td>
                <td class="text-xs">{{ formatTime(item.created_at) }}<br />{{ formatTime(item.expires_at) }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="flex items-center justify-between text-xs text-base-content/60">
          <span>已加载 {{ approvals.length }} 条</span>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="!hasMore || listLoading" @click="loadList(false)">
            <span v-if="listLoading" class="loading loading-spinner loading-xs"></span>
            加载更多
          </button>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">审批详情与操作</h2>
        <div v-if="!selectedId" class="text-sm text-base-content/60">点击左侧审批查看参数、摘要与决定/执行/撤销操作。</div>
        <template v-else>
          <div v-if="detailLoading && !detail" class="loading loading-spinner loading-sm"></div>
          <ErrorNotice v-if="detailError" :error="detailError" title="读取审批详情失败" />
          <template v-if="detail">
            <div class="flex flex-wrap items-center gap-2">
              <Badge :text="label(APPROVAL_STATUS_LABELS, detail.status)" :tone="statusTone(detail.status)" />
              <span class="text-sm font-medium">{{ label(APPROVAL_ACTION_LABELS, detail.action) }}</span>
              <span class="font-mono text-xs text-base-content/60" :title="detail.approval_id">{{ detail.approval_id }}</span>
            </div>

            <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs">
              <span class="text-base-content/60">动作</span>
              <span class="font-mono">{{ detail.action }}</span>
              <span class="text-base-content/60">请求者</span>
              <span>{{ requesterText(detail) }}</span>
              <span class="text-base-content/60">目标会话</span>
              <span class="font-mono">{{ detail.target_session_id ?? "—" }}</span>
              <span class="text-base-content/60">创建 / 过期</span>
              <span>{{ formatTime(detail.created_at) }} · {{ formatTime(detail.expires_at) }}</span>
              <span class="text-base-content/60">决定</span>
              <span>
                {{ detail.decided_at ? `${formatTime(detail.decided_at)} · ${principalText(detail.decided_by)} · ${label(APPROVAL_DECISION_LABELS, detail.status === "denied" ? "deny" : "approve")}` : "—" }}
              </span>
              <span class="text-base-content/60">决定原因</span>
              <span>{{ detail.decision_reason ?? "—" }}</span>
              <span class="text-base-content/60">执行时间</span>
              <span>{{ formatTime(detail.executed_at) }}</span>
              <span class="text-base-content/60">撤销时间 / 原因</span>
              <span>{{ formatTime(detail.revoked_at) }} · {{ detail.revoked_reason ?? "—" }}</span>
              <span class="text-base-content/60">payload_digest</span>
              <span class="break-all font-mono">{{ detail.payload_digest }}</span>
              <span class="text-base-content/60">preview_digest</span>
              <span class="break-all font-mono">{{ detail.preview_digest }}</span>
            </div>

            <div>
              <div class="mb-1 text-xs text-base-content/60">规范化参数 params</div>
              <pre class="max-h-56 overflow-auto whitespace-pre-wrap break-all rounded bg-base-200 p-2 font-mono text-xs">{{ jsonText(detail.params) }}</pre>
            </div>

            <ErrorNotice v-if="detail.execution_error" :error="detail.execution_error" title="最近一次执行失败" compact />
            <div v-if="detail.execution_result !== undefined" class="text-xs">
              <JsonDetails :value="detail.execution_result" label="查看执行结果 execution_result" />
            </div>
            <div v-if="lastExecuteResult" class="rounded bg-base-200 p-2 text-xs">
              <div class="font-medium">本次执行结果</div>
              <div class="font-mono">status {{ label(APPROVAL_STATUS_LABELS, lastExecuteResult.status) || lastExecuteResult.status }} · {{ formatTime(lastExecuteResult.executed_at) }}</div>
              <JsonDetails :value="lastExecuteResult" label="查看 ApprovalExecuteResult JSON" />
            </div>

            <div class="flex flex-col gap-2 rounded border border-base-300 p-2 text-xs">
              <div class="text-sm font-medium">操作</div>
              <div v-if="detail.status === 'pending'" class="text-base-content/60">待审批：可以批准、拒绝或撤销。</div>
              <div v-else-if="detail.status === 'approved'" class="text-base-content/60">
                已批准：<template v-if="executableAction">可在此执行或撤销；执行前 Core 会重新核对资源状态与预览摘要。</template>
                <template v-else>该动作由请求者携带 approval_id 重试原请求，不通过 admin.approval.execute 执行；可撤销。</template>
              </div>
              <div v-else class="text-base-content/60">当前状态为“{{ label(APPROVAL_STATUS_LABELS, detail.status) }}”，不能再决定、执行或撤销。</div>
              <label v-if="canDecide || canRevoke" class="form-control">
                <span class="mb-1 text-base-content/60">决定 / 撤销原因（可选，≤512 字符）</span>
                <input v-model="reason" class="input input-xs w-full" maxlength="512" />
              </label>
              <div class="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  class="btn btn-success btn-sm"
                  :disabled="!canDecide || busy"
                  @click="decide('approve')"
                >
                  批准
                </button>
                <button
                  type="button"
                  class="btn btn-outline btn-error btn-sm"
                  :disabled="!canDecide || busy"
                  @click="decide('deny')"
                >
                  拒绝
                </button>
                <button
                  type="button"
                  class="btn btn-primary btn-sm"
                  :disabled="!canExecute || busy"
                  :title="executableAction ? '执行前 Core 会重新核对资源状态与预览摘要' : '该动作由请求者携带 approval_id 重试原请求'"
                  @click="requestExecute"
                >
                  <span v-if="busy" class="loading loading-spinner loading-xs"></span>
                  执行
                </button>
                <button
                  type="button"
                  class="btn btn-outline btn-warning btn-sm"
                  :disabled="!canRevoke || busy"
                  @click="requestRevoke"
                >
                  撤销
                </button>
                <span v-if="busy" class="text-base-content/60">处理中…</span>
              </div>
              <ErrorNotice v-if="actionError" :error="actionError" title="审批操作失败" />
            </div>

            <JsonDetails :value="detail" label="查看完整 ApprovalView JSON" />
          </template>
        </template>
      </div>
    </section>

    <ConfirmDialog
      :open="confirmText !== null"
      :title="confirmText?.title ?? ''"
      :message="confirmText?.message"
      :confirm-label="confirmText?.label"
      :danger="confirmText?.danger"
      :busy="busy"
      @confirm="confirmAction"
      @cancel="confirm = null"
    />
  </div>
</template>
