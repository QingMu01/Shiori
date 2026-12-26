<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import JsonDetails from "../ui/JsonDetails.vue";
import {
  canDecideApproval,
  canExecuteApproval,
  canRevokeApproval,
} from "../../core/approval/approval.ts";
import type { ApprovalPresentation } from "../../core/approval/approvalPresentation.ts";
import { formatTime, jsonText, shortId } from "../../core/format.ts";
import {
  APPROVAL_DECISION_LABELS,
  APPROVAL_STATUS_LABELS,
  label,
} from "../../core/labels.ts";
import type { ApiError, ApprovalView } from "../../core/types/index.ts";

const props = defineProps<{
  approval: ApprovalView;
  presentation: ApprovalPresentation;
  busy?: boolean;
  error?: ApiError | null;
}>();

const emit = defineEmits<{
  decide: [decision: "approve" | "deny", reason?: string];
  execute: [];
  revoke: [reason?: string];
}>();

const STATUS_TONE: Record<string, "ghost" | "info" | "success" | "warning" | "error" | "neutral"> = {
  pending: "warning",
  approved: "info",
  denied: "error",
  expired: "neutral",
  revoked: "neutral",
  consumed: "success",
};

const now = ref(Date.now());
let timer: ReturnType<typeof setInterval> | null = null;

const reasonOpen = ref(false);
const reason = ref("");
type ConfirmKind = "approve" | "execute" | "revoke" | null;
const confirmKind = ref<ConfirmKind>(null);

onMounted(() => {
  timer = setInterval(() => {
    now.value = Date.now();
  }, 30_000);
});

onBeforeUnmount(() => {
  if (timer !== null) {
    clearInterval(timer);
    timer = null;
  }
});

watch(
  () => [props.approval.approval_id, props.approval.status],
  () => {
    reasonOpen.value = false;
    reason.value = "";
    confirmKind.value = null;
  },
);

const canDecide = computed(() => canDecideApproval(props.approval.status));
const canExecute = computed(() => canExecuteApproval(props.approval.status, props.approval.action));
const canRevoke = computed(() => canRevokeApproval(props.approval.status));
const executeLabel = computed(() => (props.approval.status === "approved" ? "重试执行" : "执行"));

const expiryText = computed(() => {
  const expires = props.approval.expires_at;
  if (props.approval.status !== "pending") return `有效期至 ${formatTime(expires)}`;
  const timestamp = Date.parse(expires);
  if (Number.isNaN(timestamp)) return `有效期至 ${formatTime(expires)}`;
  const diff = timestamp - now.value;
  if (diff <= 0) return `已过有效期 · ${formatTime(expires)}`;
  let remaining: string;
  if (diff < 60_000) remaining = "不足 1 分钟";
  else if (diff < 3_600_000) remaining = `${Math.floor(diff / 60_000)} 分钟`;
  else if (diff < 86_400_000) remaining = `${Math.floor(diff / 3_600_000)} 小时`;
  else remaining = `${Math.floor(diff / 86_400_000)} 天`;
  return `还剩 ${remaining} · ${formatTime(expires)}`;
});

function trimmedReason(): string | undefined {
  const value = reason.value.trim();
  return value ? value : undefined;
}

function requestApprove(): void {
  if (props.busy) return;
  if (props.presentation.danger) {
    confirmKind.value = "approve";
    return;
  }
  emit("decide", "approve", trimmedReason());
}

function requestExecute(): void {
  if (props.busy) return;
  if (props.presentation.danger) {
    confirmKind.value = "execute";
    return;
  }
  emit("execute");
}

function requestRevoke(): void {
  if (props.busy) return;
  confirmKind.value = "revoke";
}

function confirmAction(): void {
  const kind = confirmKind.value;
  confirmKind.value = null;
  if (kind === "approve") emit("decide", "approve", trimmedReason());
  else if (kind === "execute") emit("execute");
  else if (kind === "revoke") emit("revoke", trimmedReason());
}

const confirmText = computed(() => {
  if (confirmKind.value === "approve") {
    return {
      title: props.presentation.danger ? "确认批准高风险操作" : "确认批准",
      message: `确认批准「${props.presentation.title}」吗？\n\n${props.presentation.summary}`,
      label: props.presentation.approveLabel,
      danger: props.presentation.danger,
    };
  }
  if (confirmKind.value === "execute") {
    return {
      title: "确认执行审批动作",
      message:
        "执行前会重新检查目标资源与当前状态；若与审批时的预览不一致，Core 会拒绝执行并记录执行错误。确定执行吗？",
      label: executeLabel.value,
      danger: props.presentation.danger,
    };
  }
  if (confirmKind.value === "revoke") {
    return {
      title: "撤销审批",
      message: "撤销后该审批不能再批准、执行或重试；已执行的审批不能撤销。确定撤销吗？",
      label: "撤销",
      danger: true,
    };
  }
  return null;
});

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
</script>

<template>
  <article
    class="card bg-base-100 shadow-sm"
    :class="{ 'border border-error/40': presentation.danger && approval.status === 'pending' }"
  >
    <div class="card-body gap-3 p-4">
      <header class="flex min-w-0 flex-col gap-1">
        <div class="flex flex-wrap items-center gap-2">
          <Badge
            :text="label(APPROVAL_STATUS_LABELS, approval.status)"
            :tone="STATUS_TONE[approval.status] ?? 'neutral'"
          />
          <Badge v-if="presentation.danger" text="高风险操作" tone="error" />
          <span class="text-xs text-base-content/60">{{ presentation.actionLabel }}</span>
          <span class="ml-auto text-xs whitespace-nowrap text-base-content/60">{{ expiryText }}</span>
        </div>
        <h3 class="text-base font-semibold break-words">{{ presentation.title }}</h3>
        <div class="text-xs text-base-content/60">
          请求者：{{ presentation.requesterLabel }}
          <span v-if="approval.target_session_id"> · 目标会话 {{ shortId(approval.target_session_id) }}</span>
        </div>
      </header>

      <p class="text-sm whitespace-pre-wrap text-base-content/80">{{ presentation.summary }}</p>

      <ul v-if="presentation.facts.length > 0" class="list-disc space-y-0.5 pl-5 text-xs text-base-content/70">
        <li v-for="(fact, index) in presentation.facts" :key="index">{{ fact }}</li>
      </ul>

      <div v-if="approval.status === 'approved'" class="alert alert-info alert-soft text-xs">
        <span v-if="presentation.executeMode === 'requester'">
          已批准，等待 AI 重新发起同一请求后生效；也可以撤销。
        </span>
        <span v-else-if="canExecute">已批准，可执行或撤销；执行前会重新核对资源状态与预览摘要。</span>
        <span v-else>已批准，可撤销。</span>
      </div>

      <ErrorNotice
        v-if="approval.execution_error"
        :error="approval.execution_error"
        title="最近一次执行失败"
        compact
      />
      <ErrorNotice v-if="error" :error="error" title="审批操作失败" compact />

      <div v-if="canDecide || canRevoke" class="flex flex-col gap-1">
        <button
          type="button"
          class="btn btn-ghost btn-xs self-start px-1"
          @click="reasonOpen = !reasonOpen"
        >
          {{ reasonOpen ? "收起原因" : "添加原因（可选）" }}
        </button>
        <label v-if="reasonOpen" class="form-control">
          <span class="mb-1 text-[11px] text-base-content/60">决定 / 撤销原因（可选，≤512 字符）</span>
          <input
            v-model="reason"
            class="input input-sm w-full"
            maxlength="512"
            placeholder="例如：已确认素材范围"
          />
        </label>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <template v-if="canDecide">
          <button
            type="button"
            class="btn btn-primary btn-sm"
            :disabled="busy"
            @click="requestApprove"
          >
            <span v-if="busy" class="loading loading-spinner loading-xs"></span>
            {{ presentation.approveLabel }}
          </button>
          <button
            type="button"
            class="btn btn-outline btn-error btn-sm"
            :disabled="busy"
            @click="emit('decide', 'deny', trimmedReason())"
          >
            拒绝
          </button>
        </template>
        <button
          v-if="canExecute"
          type="button"
          class="btn btn-primary btn-sm"
          :disabled="busy"
          @click="requestExecute"
        >
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          {{ executeLabel }}
        </button>
        <button
          v-if="canRevoke"
          type="button"
          class="btn btn-outline btn-warning btn-sm"
          :disabled="busy"
          @click="requestRevoke"
        >
          撤销
        </button>
        <span v-if="busy" class="text-xs text-base-content/60">处理中…</span>
        <span v-if="!canDecide && !canExecute && !canRevoke" class="text-xs text-base-content/60">
          当前状态不能再批准、执行或撤销。
        </span>
      </div>

      <details class="rounded-box border border-base-300 bg-base-200/40 px-3 py-2 text-xs">
        <summary class="cursor-pointer select-none text-base-content/60">技术详情</summary>
        <div class="mt-2 grid grid-cols-1 gap-x-3 gap-y-1 sm:grid-cols-[auto_1fr]">
          <span class="text-base-content/60">审批 ID</span>
          <span class="break-all font-mono">{{ approval.approval_id }}</span>
          <span class="text-base-content/60">动作</span>
          <span class="font-mono">{{ approval.action }}</span>
          <span class="text-base-content/60">payload_digest</span>
          <span class="break-all font-mono">{{ approval.payload_digest }}</span>
          <span class="text-base-content/60">preview_digest</span>
          <span class="break-all font-mono">{{ approval.preview_digest }}</span>
          <span class="text-base-content/60">创建 / 过期</span>
          <span>{{ formatTime(approval.created_at) }} · {{ formatTime(approval.expires_at) }}</span>
          <span class="text-base-content/60">决定</span>
          <span>
            {{
              approval.decided_at
                ? `${formatTime(approval.decided_at)} · ${principalText(approval.decided_by)} · ${label(
                    APPROVAL_DECISION_LABELS,
                    approval.status === "denied" ? "deny" : "approve",
                  )}`
                : "—"
            }}
          </span>
          <span class="text-base-content/60">决定原因</span>
          <span>{{ approval.decision_reason ?? "—" }}</span>
          <span class="text-base-content/60">执行时间</span>
          <span>{{ formatTime(approval.executed_at) }}</span>
          <span class="text-base-content/60">撤销时间 / 原因</span>
          <span>{{ formatTime(approval.revoked_at) }} · {{ approval.revoked_reason ?? "—" }}</span>
        </div>
        <div class="mt-2">
          <div class="mb-1 text-base-content/60">规范化参数</div>
          <pre class="max-h-56 overflow-auto rounded bg-base-200 p-2 font-mono text-xs whitespace-pre-wrap break-all">{{ jsonText(approval.params) }}</pre>
        </div>
        <div v-if="approval.execution_result !== undefined" class="mt-2">
          <JsonDetails :value="approval.execution_result" label="查看执行结果" />
        </div>
        <div v-if="approval.execution_error" class="mt-2">
          <JsonDetails :value="approval.execution_error" label="查看执行错误 JSON" />
        </div>
        <div class="mt-2">
          <JsonDetails :value="approval" label="查看完整审批 JSON" />
        </div>
      </details>
    </div>
  </article>

  <ConfirmDialog
    :open="confirmText !== null"
    :title="confirmText?.title ?? ''"
    :message="confirmText?.message"
    :confirm-label="confirmText?.label"
    :danger="confirmText?.danger"
    :busy="busy"
    @confirm="confirmAction"
    @cancel="confirmKind = null"
  />
</template>
