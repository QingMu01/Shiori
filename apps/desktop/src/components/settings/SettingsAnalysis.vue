<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { TASK_KIND_LABELS, TRIGGER_LABELS, label } from "../../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { AnalysisPolicy, AnalysisSettings, ApiError, TaskKind } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const TASKS: readonly TaskKind[] = ["semantic_analysis", "text_embedding", "visual_embedding", "ocr"];

const settings = ref<AnalysisSettings | null>(null);
const settingsForm = reactive({ timezone: "UTC", daily_budget_cents: "0", max_concurrency: "1" });
const settingsError = ref<ApiError | null>(null);
const busy = ref(false);
const loadError = ref<ApiError | null>(null);

const policies = ref<AnalysisPolicy[]>([]);
const providerIds = ref<string[]>([]);
const drafts = reactive<Record<string, { enabled: boolean; trigger: string; provider_id: string; outbound_authorized: boolean; windows: { start_local: string; end_local: string }[] }>>({});
const policyErrors = reactive<Record<string, ApiError | null>>({});

onMounted(async () => {
  try {
    const [loaded, listed, providers] = await Promise.all([api.adminSettingsGet(), api.adminPolicyList(), api.adminProviderList()]);
    settings.value = loaded;
    settingsForm.timezone = loaded.timezone;
    settingsForm.daily_budget_cents = String(loaded.daily_budget_cents);
    settingsForm.max_concurrency = String(loaded.max_concurrency);
    policies.value = listed.policies;
    providerIds.value = providers.providers.map((provider) => provider.provider_id);
    for (const policy of listed.policies) {
      drafts[policy.task_kind] = {
        enabled: policy.enabled,
        trigger: policy.trigger,
        provider_id: policy.provider_id ?? "",
        outbound_authorized: policy.outbound_authorized,
        windows: (policy.windows ?? []).map((window) => ({ ...window })),
      };
    }
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
});

const settingsDirty = computed(() => {
  const current = settings.value;
  if (!current) return false;
  return (
    settingsForm.timezone.trim() !== current.timezone ||
    settingsForm.daily_budget_cents.trim() !== String(current.daily_budget_cents) ||
    settingsForm.max_concurrency.trim() !== String(current.max_concurrency)
  );
});

function countValue(text: string): number | undefined {
  const trimmed = text.trim();
  return trimmed === "" ? undefined : Number(trimmed);
}

async function saveSettings(): Promise<void> {
  const current = settings.value;
  if (!current) return;
  settingsError.value = null;
  busy.value = true;
  // Only changed fields are sent; omitted fields keep their value.
  const params: Record<string, unknown> = {};
  if (settingsForm.timezone.trim() !== current.timezone) params.timezone = settingsForm.timezone.trim();
  if (settingsForm.daily_budget_cents.trim() !== String(current.daily_budget_cents)) {
    const value = countValue(settingsForm.daily_budget_cents);
    if (value !== undefined) params.daily_budget_cents = value;
  }
  if (settingsForm.max_concurrency.trim() !== String(current.max_concurrency)) {
    const value = countValue(settingsForm.max_concurrency);
    if (value !== undefined) params.max_concurrency = value;
  }
  try {
    const result = await api.adminSettingsSet(params, newIdempotencyKey("admin.analysis.settings.set"));
    settings.value = result;
    settingsForm.timezone = result.timezone;
    settingsForm.daily_budget_cents = String(result.daily_budget_cents);
    settingsForm.max_concurrency = String(result.max_concurrency);
    notify({ kind: "success", title: "分析设置已保存" });
  } catch (caught) {
    settingsError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

function addWindow(taskKind: string): void {
  drafts[taskKind]?.windows.push({ start_local: "01:00", end_local: "03:00" });
}

function removeWindow(taskKind: string, index: number): void {
  drafts[taskKind]?.windows.splice(index, 1);
}

async function savePolicy(taskKind: string): Promise<void> {
  const draft = drafts[taskKind];
  if (!draft) return;
  policyErrors[taskKind] = null;
  busy.value = true;
  const params: Record<string, unknown> = {
    task_kind: taskKind,
    enabled: draft.enabled,
    trigger: draft.trigger,
    outbound_authorized: draft.outbound_authorized,
    ...(draft.provider_id ? { provider_id: draft.provider_id } : {}),
    // Non-scheduled triggers must leave `windows` out.
    ...(draft.trigger === "scheduled" ? { windows: draft.windows } : {}),
  };
  try {
    const result = await api.adminPolicySet(params, newIdempotencyKey("admin.analysis.policy.set"));
    policies.value = policies.value.map((policy) => (policy.task_kind === taskKind ? result : policy));
    notify({ kind: "success", title: `${label(TASK_KIND_LABELS, taskKind)}策略已保存` });
  } catch (caught) {
    policyErrors[taskKind] = normalizeError(caught);
    notifyError("保存策略失败", caught);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">分析设置（库级）</h2>
        <div class="text-xs text-base-content/60">
          时区用于划分预算日，只接受 <code class="rounded bg-base-200 px-1">UTC</code>、<code class="rounded bg-base-200 px-1">Z</code> 或固定偏移
          <code class="rounded bg-base-200 px-1">±HH:MM</code>；日预算为 0 时只允许零费用调用。
        </div>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取分析设置失败" />
        <form v-else class="grid gap-3 text-sm sm:grid-cols-3" @submit.prevent="saveSettings">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">时区</span>
            <input v-model="settingsForm.timezone" class="input input-sm font-mono" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">日预算（分）</span>
            <input v-model="settingsForm.daily_budget_cents" class="input input-sm" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">并发上限（≥ 1）</span>
            <input v-model="settingsForm.max_concurrency" class="input input-sm" inputmode="numeric" />
          </label>
          <div class="flex items-center gap-3 sm:col-span-3">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="busy || !settingsDirty">保存设置</button>
            <span v-if="!settingsDirty" class="text-xs text-base-content/60">没有未保存的修改</span>
          </div>
          <ErrorNotice v-if="settingsError" :error="settingsError" title="保存分析设置失败" compact />
        </form>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">任务策略</h2>
        <div class="text-xs text-base-content/60">
          启用、外发授权、具备能力的已启用提供方以及预算/并发/时间窗都满足时才会发起模型调用；默认新库不产生任何外部调用。
        </div>
        <div class="grid gap-3 lg:grid-cols-2">
          <form
            v-for="taskKind in TASKS"
            :key="taskKind"
            class="flex flex-col gap-2 rounded border border-base-300 p-3 text-sm"
            @submit.prevent="savePolicy(taskKind)"
          >
            <div class="flex items-center gap-2">
              <span class="font-medium">{{ label(TASK_KIND_LABELS, taskKind) }}</span>
              <Badge :text="label(TRIGGER_LABELS, drafts[taskKind]?.trigger)" tone="info" />
            </div>
            <template v-if="drafts[taskKind]">
              <label class="flex items-center gap-2">
                <input v-model="drafts[taskKind].enabled" type="checkbox" class="checkbox checkbox-xs" />
                启用任务
              </label>
              <label class="flex flex-wrap items-center gap-2">
                触发方式
                <select v-model="drafts[taskKind].trigger" class="select select-sm min-w-0 max-w-full">
                  <option value="auto">自动（新变化时）</option>
                  <option value="manual">手动（批次提交）</option>
                  <option value="scheduled">定时（时间窗内扫描积压）</option>
                </select>
              </label>
              <div v-if="drafts[taskKind].trigger === 'scheduled'" class="flex flex-col gap-1">
                <div class="text-xs text-base-content/60">时间窗（库本地时间，同一日内，左闭右开）</div>
                <div v-for="(window, index) in drafts[taskKind].windows" :key="index" class="flex items-center gap-1">
                  <input v-model="window.start_local" type="time" class="input input-xs" />
                  <span>–</span>
                  <input v-model="window.end_local" type="time" class="input input-xs" />
                  <button type="button" class="btn btn-ghost btn-xs" @click="removeWindow(taskKind, index)">移除</button>
                </div>
                <button type="button" class="btn btn-ghost btn-xs self-start" @click="addWindow(taskKind)">添加时间窗</button>
              </div>
              <label class="flex flex-wrap items-center gap-2">
                提供方
                <select v-model="drafts[taskKind].provider_id" class="select select-sm min-w-0 max-w-full">
                  <option value="">自动选择（第一个具备能力且启用的提供方）</option>
                  <option v-for="id in providerIds" :key="id" :value="id">{{ id }}</option>
                </select>
              </label>
              <label class="flex items-start gap-2">
                <input v-model="drafts[taskKind].outbound_authorized" type="checkbox" class="checkbox checkbox-xs mt-0.5" />
                <span>
                  允许外发（把带编号的预览图或文本发送给提供方）
                  <span v-if="drafts[taskKind].outbound_authorized" class="text-warning">· 资产画面将离开本机</span>
                </span>
              </label>
              <button type="submit" class="btn btn-primary btn-sm self-start" :disabled="busy">保存策略</button>
            </template>
            <ErrorNotice v-if="policyErrors[taskKind]" :error="policyErrors[taskKind]" compact />
          </form>
        </div>
      </div>
    </section>
  </div>
</template>
