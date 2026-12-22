<script setup lang="ts">
import { onMounted, reactive, ref } from "vue";

import Badge from "../Badge.vue";
import ErrorNotice from "../ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { shortId } from "../../core/format.ts";
import { PRINCIPAL_KIND_LABELS, TIER_LABELS, label } from "../../core/labels.ts";
import { normalizeError } from "../../core/transport.ts";
import type { ApiError, IssueSessionResult } from "../../core/types.ts";
import { connection } from "../../stores/connection.ts";
import { notify } from "../../stores/notice.ts";
import { loadOutputRoots, outputRoots } from "../../stores/outputRoots.ts";

const emit = defineEmits<{ issued: [] }>();

const TTL_OPTIONS = [
  { value: "3600", text: "1 小时" },
  { value: "86400", text: "1 天" },
  { value: "604800", text: "7 天" },
  { value: "2592000", text: "30 天" },
  { value: "0", text: "无限制（永久有效）" },
];
const TIERS = ["read_only", "metadata_write", "full_content_write"] as const;
const PRINCIPAL_KINDS = ["ai", "human"] as const;
const ADAPTER_OPTIONS = [
  { value: "mcp", text: "MCP 客户端" },
  { value: "cli", text: "命令行工具" },
  { value: "ui", text: "桌面界面" },
  { value: "other", text: "其他…" },
];

const form = reactive({
  principal_kind: "ai" as (typeof PRINCIPAL_KINDS)[number],
  principal_id: "",
  display_name: "",
  adapter: "mcp",
  custom_adapter: "",
  client_name: "",
  tier: "read_only" as (typeof TIERS)[number],
  ttl_seconds: "86400",
  quota_minute: "",
  quota_day: "",
  quota_batch: "",
  quota_bytes: "",
  output_root_ids: [] as string[],
});
const issuing = ref(false);
const issueError = ref<ApiError | null>(null);
const issued = ref<IssueSessionResult | null>(null);
const copied = ref(false);

/** Blank quota fields are omitted so Core applies "unlimited". */
function quotaValue(text: string): number | undefined {
  const trimmed = text.trim();
  return trimmed === "" ? undefined : Number(trimmed);
}

onMounted(() => {
  void loadOutputRoots();
});

async function issue(): Promise<void> {
  issuing.value = true;
  issueError.value = null;
  const quota: Record<string, unknown> = {};
  const minute = quotaValue(form.quota_minute);
  const day = quotaValue(form.quota_day);
  const batch = quotaValue(form.quota_batch);
  const bytes = quotaValue(form.quota_bytes);
  if (minute !== undefined) quota.max_requests_per_minute = minute;
  if (day !== undefined) quota.max_requests_per_day = day;
  if (batch !== undefined) quota.max_batch_size = batch;
  if (bytes !== undefined) quota.max_content_bytes = bytes;
  const adapter = form.adapter === "other" ? form.custom_adapter.trim() : form.adapter;
  try {
    const result = await api.adminSessionIssue({
      principal: {
        kind: form.principal_kind,
        id: form.principal_id.trim(),
        ...(form.display_name.trim() ? { display_name: form.display_name.trim() } : {}),
      },
      adapter,
      ...(form.client_name.trim() ? { client_name: form.client_name.trim() } : {}),
      tier: form.tier,
      ttl_seconds: Number(form.ttl_seconds),
      ...(Object.keys(quota).length > 0 ? { quota } : {}),
      ...(form.output_root_ids.length > 0 && connection.server
        ? {
            scope: {
              library_id: connection.server.server.library_id,
              output_root_ids: [...form.output_root_ids],
            },
          }
        : {}),
    });
    issued.value = result;
    copied.value = false;
    form.output_root_ids = [];
    notify({ kind: "success", title: "会话令牌已签发" });
    emit("issued");
  } catch (caught) {
    issueError.value = normalizeError(caught);
  } finally {
    issuing.value = false;
  }
}

async function copyToken(): Promise<void> {
  if (!issued.value) return;
  try {
    await navigator.clipboard.writeText(issued.value.token);
    copied.value = true;
  } catch {
    copied.value = false;
    notify({ kind: "warning", title: "复制失败，请手动选中令牌复制" });
  }
}
</script>

<template>
  <div class="flex flex-col gap-3">
    <details class="card bg-base-100 shadow-sm">
      <summary class="cursor-pointer select-none px-4 py-3 text-sm font-semibold">
        高级：手动签发会话令牌
      </summary>
      <div class="card-body gap-3 border-t border-base-300 pt-3">
        <div class="text-sm text-base-content/70">
          通常无需手动签发：AI 客户端连接时会自动以只读方式打开会话。此表单只用于预先签发显式令牌，或自定义配额、档位与初始导出目录；会话默认只读，绑定当前素材库，参数范围由 Core 判定。
        </div>
        <ErrorNotice v-if="issueError" :error="issueError" title="签发失败" />
        <form class="grid gap-3 text-sm sm:grid-cols-2 lg:grid-cols-3" @submit.prevent="issue">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">主体类型</span>
            <select v-model="form.principal_kind" class="select select-sm">
              <option v-for="kind in PRINCIPAL_KINDS" :key="kind" :value="kind">
                {{ label(PRINCIPAL_KIND_LABELS, kind) }}
              </option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">主体 ID</span>
            <input v-model="form.principal_id" class="input input-sm" placeholder="agent-dsh" required />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示名（可选）</span>
            <input v-model="form.display_name" class="input input-sm" placeholder="我的 AI 助手" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">适配器</span>
            <select v-model="form.adapter" class="select select-sm">
              <option v-for="option in ADAPTER_OPTIONS" :key="option.value" :value="option.value">
                {{ option.text }}
              </option>
            </select>
          </label>
          <label v-if="form.adapter === 'other'" class="form-control">
            <span class="mb-1 text-xs text-base-content/60">自定义适配器标识</span>
            <input v-model="form.custom_adapter" class="input input-sm" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">客户端名（可选）</span>
            <input v-model="form.client_name" class="input input-sm" placeholder="DSH" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">权限档位</span>
            <select v-model="form.tier" class="select select-sm">
              <option v-for="tier in TIERS" :key="tier" :value="tier">{{ label(TIER_LABELS, tier) }}</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">有效期</span>
            <select v-model="form.ttl_seconds" class="select select-sm">
              <option v-for="option in TTL_OPTIONS" :key="option.value" :value="option.value">
                {{ option.text }}
              </option>
            </select>
          </label>
          <fieldset class="form-control sm:col-span-2 lg:col-span-3">
            <legend class="mb-1 text-xs text-base-content/60">配额（留空表示不限制）</legend>
            <div class="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">每分钟请求</span>
                <input v-model="form.quota_minute" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">每天请求</span>
                <input v-model="form.quota_day" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">批量上限</span>
                <input v-model="form.quota_batch" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">内容字节</span>
                <input v-model="form.quota_bytes" class="input input-sm" inputmode="numeric" />
              </label>
            </div>
          </fieldset>
          <fieldset v-if="outputRoots.items.length > 0" class="form-control sm:col-span-2 lg:col-span-3">
            <legend class="mb-1 text-xs text-base-content/60">初始导出目录授权（可选，签发时同时写入授权）</legend>
            <div class="flex flex-wrap gap-3">
              <label
                v-for="root in outputRoots.items"
                :key="root.root_id"
                class="flex items-center gap-1 text-xs"
              >
                <input
                  v-model="form.output_root_ids"
                  type="checkbox"
                  class="checkbox checkbox-xs"
                  :value="root.root_id"
                />
                <span>{{ root.label || `目录 ${shortId(root.root_id)}` }}</span>
                <span class="break-all font-mono text-base-content/60">{{ root.path }}</span>
              </label>
            </div>
          </fieldset>
          <div class="sm:col-span-2 lg:col-span-3">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="issuing">
              <span v-if="issuing" class="loading loading-spinner loading-xs"></span>
              签发
            </button>
          </div>
        </form>
      </div>
    </details>

    <section v-if="issued" class="card border-warning bg-base-100 shadow-sm">
      <div class="card-body gap-3 p-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h2 class="card-title text-base">
            新会话已签发：{{ issued.session.principal.display_name || issued.session.principal.id }}
            <Badge :text="shortId(issued.session.session_id)" tone="ghost" />
          </h2>
          <button type="button" class="btn btn-ghost btn-xs" @click="issued = null">我已保存</button>
        </div>
        <div class="alert alert-warning alert-soft text-sm">
          令牌只显示这一次：Core 只保存令牌的哈希，关闭后无法再次取回。请立即交给对应的 AI 客户端（例如写入
          <code class="rounded bg-base-200 px-1">SHIORI_SESSION_TOKEN</code>）。
        </div>
        <div class="flex items-center gap-2">
          <input class="input input-sm w-full font-mono" :value="issued.token" readonly />
          <button type="button" class="btn btn-sm" @click="copyToken">{{ copied ? "已复制" : "复制" }}</button>
        </div>
      </div>
    </section>
  </div>
</template>
