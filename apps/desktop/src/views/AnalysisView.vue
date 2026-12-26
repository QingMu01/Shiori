<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/ui/Badge.vue";
import ConfirmDialog from "../components/ui/ConfirmDialog.vue";
import ErrorNotice from "../components/ui/ErrorNotice.vue";
import FractionBar from "../components/ui/FractionBar.vue";
import JsonDetails from "../components/ui/JsonDetails.vue";
import { useLoader } from "../composables/useLoader.ts";
import { hasRetryableFailures, retryFailedHint } from "../core/analysis.ts";
import { api } from "../core/api.ts";
import { formatCents, formatNumber, formatTime, shortId } from "../core/format.ts";
import {
  TASK_KIND_LABELS,
  TRIGGER_LABELS,
  USAGE_STATUS_LABELS,
  WAIT_REASON_LABELS,
  label,
} from "../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type {
  AnalysisBatchParams,
  AnalysisBatchPreviewResult,
  AnalysisBatchSubmitResult,
  AnalysisCoverageResult,
  AnalysisPolicy,
  AnalysisTaskCoverage,
  AnalysisUsageResult,
  ApiError,
  TaskKind,
} from "../core/types/index.ts";
import { collections, loadCollections } from "../stores/collections.ts";
import { events } from "../stores/events.ts";
import { goTo, navigation, openAsset, openJob } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";

type Scope = "collection" | "asset_class" | "all" | "assets";
const TASKS: readonly TaskKind[] = ["semantic_analysis", "text_embedding", "visual_embedding", "ocr"];

const scopeCollection = ref("");
const coverage = ref<AnalysisCoverageResult | null>(null);
const coverageLoader = useLoader();
const policies = ref<AnalysisPolicy[] | null>(null);
const policiesMissing = ref<ApiError | null>(null);

async function loadCoverage(): Promise<void> {
  const params: Record<string, unknown> = {};
  if (scopeCollection.value) params.collection_id = scopeCollection.value;
  const outcome = await coverageLoader.run(() => api.analysisCoverage(params));
  if (outcome) coverage.value = outcome;
}

async function loadPolicies(): Promise<void> {
  try {
    policies.value = (await api.adminPolicyList()).policies;
    policiesMissing.value = null;
  } catch (caught) {
    policies.value = null;
    policiesMissing.value = normalizeError(caught);
  }
}

const policyByKind = computed(() => {
  const map: Partial<Record<TaskKind, AnalysisPolicy>> = {};
  for (const policy of policies.value ?? []) map[policy.task_kind] = policy;
  return map;
});

// --- batch preview and submit -------------------------------------------------

const batch = reactive({
  task_kind: "semantic_analysis" as TaskKind,
  scope: "all" as Scope,
  collection_id: "",
  asset_class: "static_image",
  asset_ids_text: "",
  retry_failed: false,
});
const preview = ref<AnalysisBatchPreviewResult | null>(null);
const submitted = ref<AnalysisBatchSubmitResult | null>(null);
const batchLoader = useLoader();
const batchError = ref<ApiError | null>(null);
const busy = ref(false);
const confirming = ref(false);

function batchParams(): AnalysisBatchParams {
  const params: AnalysisBatchParams = { task_kind: batch.task_kind };
  if (batch.scope === "collection") params.collection_id = batch.collection_id;
  else if (batch.scope === "asset_class") params.asset_class = batch.asset_class as AnalysisBatchParams["asset_class"];
  else if (batch.scope === "assets") {
    params.asset_ids = batch.asset_ids_text
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0);
  }
  if (batch.retry_failed) params.retry_failed = true;
  return params;
}

/** Jump from a coverage row into the preview with the same scope prefilled. */
function preset(taskKind: TaskKind, retryFailed: boolean): void {
  batch.task_kind = taskKind;
  batch.retry_failed = retryFailed;
  if (scopeCollection.value) {
    batch.scope = "collection";
    batch.collection_id = scopeCollection.value;
  } else {
    batch.scope = "all";
  }
  resetBatchOutcome();
  document.getElementById("shiori-batch-preview")?.scrollIntoView({ behavior: "smooth", block: "start" });
}

function resetBatchOutcome(): void {
  preview.value = null;
  submitted.value = null;
  batchError.value = null;
}

function applyPreset(params: AnalysisBatchParams): void {
  batch.task_kind = params.task_kind;
  batch.retry_failed = params.retry_failed === true;
  if (params.collection_id) {
    batch.scope = "collection";
    batch.collection_id = params.collection_id;
  } else if (params.asset_class) {
    batch.scope = "asset_class";
    batch.asset_class = params.asset_class;
  } else if (params.asset_ids) {
    batch.scope = "assets";
    batch.asset_ids_text = params.asset_ids.join("\n");
  } else {
    batch.scope = "all";
  }
  resetBatchOutcome();
}

watch(
  () => navigation.batchPreset,
  (params) => {
    if (params) {
      applyPreset(params);
      navigation.batchPreset = null;
    }
  },
  { immediate: true },
);

watch(
  () => [batch.task_kind, batch.scope, batch.collection_id, batch.asset_class, batch.asset_ids_text, batch.retry_failed],
  () => resetBatchOutcome(),
);

async function runPreview(): Promise<void> {
  const outcome = await batchLoader.run(() => api.adminBatchPreview(batchParams()));
  if (outcome) preview.value = outcome;
}

async function submitConfirmed(): Promise<void> {
  if (!preview.value) return;
  busy.value = true;
  try {
    const result = await api.adminBatchSubmit(batchParams(), newIdempotencyKey("admin.analysis.batch.submit"));
    submitted.value = result;
    notify({ kind: "success", title: `已提交分析批次，任务 ${shortId(result.job_id)}` });
  } catch (caught) {
    batchError.value = normalizeError(caught);
    notifyError("提交分析批次失败", caught);
  } finally {
    busy.value = false;
    confirming.value = false;
  }
}

// --- usage ---------------------------------------------------------------------

const usage = ref<AnalysisUsageResult | null>(null);
const usageDay = ref("");
const usageLoader = useLoader();

async function loadUsage(): Promise<void> {
  const day = usageDay.value.trim();
  const outcome = await usageLoader.run(() => api.adminUsage(day ? { day } : {}));
  if (outcome) {
    usage.value = outcome;
    if (!day) usageDay.value = outcome.day;
  }
}

const batchFailure = computed(() => batchLoader.error.value ?? batchError.value);

const usagePercent = computed(() => {
  const value = usage.value;
  if (!value || value.daily_budget_cents <= 0) return 0;
  return Math.round((value.spent_cents / value.daily_budget_cents) * 100);
});

const USAGE_TONE: Record<string, "success" | "error" | "warning" | "info" | "neutral"> = {
  succeeded: "success",
  failed: "error",
  unknown: "warning",
  reserved: "info",
  cancelled: "neutral",
};

// --- coverage helpers ----------------------------------------------------------

function waitingReasons(task: AnalysisTaskCoverage): { reason: string; count: number }[] {
  return Object.entries(task.waiting)
    .map(([reason, count]) => ({ reason, count }))
    .sort((a, b) => b.count - a.count);
}

onMounted(async () => {
  await Promise.all([loadCollections(), loadCoverage(), loadPolicies(), loadUsage()]);
});

// Analysis results settle through jobs; refresh the read models when they move.
watch(
  () => events.jobs,
  () => {
    void loadCoverage();
    void loadUsage();
  },
);
</script>

<template>
  <div class="mx-auto flex max-w-6xl flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">覆盖率</h2>
        <div class="flex flex-wrap items-center gap-3">
          <label class="flex items-center gap-2 text-sm whitespace-nowrap">
            范围
            <select v-model="scopeCollection" class="select select-sm min-w-0 max-w-full" @change="loadCoverage">
              <option value="">全部活跃资产</option>
              <option v-for="item in collections.items" :key="item.collection_id" :value="item.collection_id">{{ item.name }}</option>
            </select>
          </label>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="coverageLoader.loading.value" @click="loadCoverage">刷新</button>
          <span v-if="coverage" class="text-xs text-base-content/60">共 {{ formatNumber(coverage.total_active) }} 个活跃资产</span>
        </div>
        <div class="text-xs text-base-content/60">
          分母是范围内适用的活跃资产；覆盖率只按当前版本与当前生效的提供方/模型/版本计算。模型建议属于派生层，不计入权威描述。
        </div>
        <ErrorNotice v-if="coverageLoader.error.value" :error="coverageLoader.error.value" title="读取覆盖率失败" />
        <template v-if="coverage">
          <div class="flex flex-col gap-1">
            <FractionBar :numerator="coverage.authoritative_descriptions?.covered ?? 0" :denominator="coverage.authoritative_descriptions?.total ?? coverage.total_active" label="权威描述" />
            <FractionBar :numerator="coverage.authoritative_tags?.covered ?? 0" :denominator="coverage.authoritative_tags?.total ?? coverage.total_active" label="权威标签" />
            <FractionBar :numerator="coverage.machine_suggestions?.assets_with_suggestions ?? 0" :denominator="coverage.machine_suggestions?.total ?? coverage.total_active" label="模型建议（含部分覆盖）" />
          </div>

          <div class="grid gap-3 md:grid-cols-2">
            <div v-for="task in coverage.tasks" :key="task.task_kind" class="rounded border border-base-300 p-3">
              <div class="mb-2 flex flex-wrap items-center gap-2">
                <span class="font-medium">{{ label(TASK_KIND_LABELS, task.task_kind) }}</span>
                <Badge v-if="policyByKind[task.task_kind]" :text="`${policyByKind[task.task_kind]?.enabled ? '已启用' : '未启用'} · ${label(TRIGGER_LABELS, policyByKind[task.task_kind]?.trigger ?? '')}`" tone="ghost" />
                <button type="button" class="btn btn-outline btn-xs ml-auto" @click="preset(task.task_kind, false)">预演该任务</button>
                <button
                  type="button"
                  class="btn btn-outline btn-xs"
                  :disabled="!hasRetryableFailures(task)"
                  :title="retryFailedHint(task)"
                  @click="preset(task.task_kind, true)"
                >
                  重试失败项
                </button>
              </div>
              <FractionBar :numerator="task.covered_assets" :denominator="coverage.total_active" label="已覆盖" />
              <div class="mt-1 grid grid-cols-2 gap-x-4 gap-y-0.5 text-xs sm:grid-cols-3">
                <span>部分完成 <b>{{ task.partial_assets }}</b></span>
                <span>等待 <b>{{ task.waiting_assets }}</b></span>
                <span>失败 <b>{{ task.failed_assets }}</b></span>
                <span>待处理 <b>{{ task.pending_assets }}</b></span>
                <span>单元 {{ task.units_total }}（排队 {{ task.units_queued }} · 执行中 {{ task.units_running }} · 成功 {{ task.units_succeeded }} · 失败 {{ task.units_failed }} · 未知 {{ task.units_unknown }} · 跳过 {{ task.units_skipped }}）</span>
              </div>
              <div v-if="waitingReasons(task).length" class="mt-1 text-xs text-warning">
                等待原因：
                <span v-for="entry in waitingReasons(task)" :key="entry.reason" class="mr-2">{{ label(WAIT_REASON_LABELS, entry.reason) }} {{ entry.count }}</span>
              </div>
            </div>
          </div>

          <div class="grid gap-2 text-xs md:grid-cols-3">
            <div v-for="group in [
              { title: '视觉向量部分完成的序列', rows: coverage.visual_partial_sequences ?? [] },
              { title: '画面文字部分完成的序列', rows: coverage.ocr_partial_sequences ?? [] },
              { title: '语义分析部分覆盖的序列', rows: coverage.semantic_partial_sequences ?? [] },
            ]" :key="group.title">
              <details class="collapse-arrow collapse rounded border border-base-300">
                <summary class="cursor-pointer px-3 py-1">{{ group.title }}（{{ group.rows.length }}）</summary>
                <div class="px-3 pb-2">
                  <div v-if="group.rows.length === 0" class="text-base-content/60">无</div>
                  <ul class="flex flex-col gap-1">
                    <li v-for="row in group.rows" :key="row.asset_id" class="break-words">
                      <button type="button" class="link link-hover font-mono" @click="openAsset(row.asset_id)">{{ shortId(row.asset_id) }}</button>
                      {{ row.processed_frames }} / {{ row.applicable_frames }} 帧
                      <span v-if="row.processed_segments !== undefined">· 分段 {{ row.processed_segments }} / {{ row.applicable_segments }}</span>
                    </li>
                  </ul>
                </div>
              </details>
            </div>
          </div>
          <JsonDetails :value="coverage" label="查看完整覆盖率 JSON" />
        </template>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center gap-3">
          <h2 class="card-title text-base">任务策略摘要</h2>
          <button type="button" class="btn btn-ghost btn-xs" @click="goTo('settings')">前往管理设置</button>
        </div>
        <ErrorNotice v-if="policiesMissing" :error="policiesMissing" title="读取策略失败" compact />
        <div v-else-if="policies" class="grid gap-2 md:grid-cols-2">
          <div v-for="policy in policies" :key="policy.task_kind" class="rounded border border-base-300 p-2 text-sm">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-medium">{{ label(TASK_KIND_LABELS, policy.task_kind) }}</span>
              <Badge :text="policy.enabled ? '已启用' : '未启用'" :tone="policy.enabled ? 'success' : 'ghost'" />
              <Badge :text="label(TRIGGER_LABELS, policy.trigger)" tone="info" />
              <Badge :text="policy.outbound_authorized ? '允许外发' : '禁止外发'" :tone="policy.outbound_authorized ? 'warning' : 'ghost'" />
            </div>
            <div class="mt-1 text-xs text-base-content/60">
              提供方：{{ policy.provider_id ?? '自动选择' }}
              <template v-if="policy.windows?.length">· 时间窗：{{ policy.windows.map((w) => `${w.start_local}–${w.end_local}`).join("、") }}</template>
            </div>
          </div>
        </div>
      </div>
    </section>

    <section id="shiori-batch-preview" class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">批次预演与提交</h2>
        <div class="text-xs text-base-content/60">
          预演只读取库内信息，不发起模型调用；提交后创建一个 <code class="rounded bg-base-200 px-1">analysis_batch</code> 任务，可在“任务”页查看逐单元结果。
        </div>
        <form class="grid gap-2 text-sm sm:grid-cols-2 lg:grid-cols-3" @submit.prevent="runPreview">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">任务类型</span>
            <select v-model="batch.task_kind" class="select select-sm">
              <option v-for="kind in TASKS" :key="kind" :value="kind">{{ label(TASK_KIND_LABELS, kind) }}</option>
            </select>
          </label>
          <fieldset class="form-control">
            <legend class="mb-1 text-xs text-base-content/60">范围</legend>
            <div class="flex flex-col gap-1">
              <label class="flex flex-wrap items-center gap-2"><input v-model="batch.scope" type="radio" value="all" class="radio radio-xs" /> 全部活跃资产</label>
              <label class="flex flex-wrap items-center gap-2">
                <input v-model="batch.scope" type="radio" value="collection" class="radio radio-xs" /> 集合
                <select v-model="batch.collection_id" class="select select-xs min-w-0 max-w-full" :disabled="batch.scope !== 'collection'">
                  <option v-for="item in collections.items" :key="item.collection_id" :value="item.collection_id">{{ item.name }}</option>
                </select>
              </label>
              <label class="flex flex-wrap items-center gap-2">
                <input v-model="batch.scope" type="radio" value="asset_class" class="radio radio-xs" /> 资产类型
                <select v-model="batch.asset_class" class="select select-xs min-w-0 max-w-full" :disabled="batch.scope !== 'asset_class'">
                  <option value="static_image">静态图</option>
                  <option value="frame_sequence">帧序列</option>
                </select>
              </label>
              <label class="flex flex-wrap items-center gap-2"><input v-model="batch.scope" type="radio" value="assets" class="radio radio-xs" /> 指定资产 ID</label>
            </div>
          </fieldset>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">资产 ID（每行一个，仅“指定资产 ID”时生效）</span>
            <textarea v-model="batch.asset_ids_text" class="textarea textarea-sm font-mono" rows="4" :disabled="batch.scope !== 'assets'" />
          </label>
          <label class="flex items-center gap-2 text-xs sm:col-span-2 lg:col-span-3">
            <input v-model="batch.retry_failed" type="checkbox" class="checkbox checkbox-xs" />
            仅重试失败项（把当前目标下失败的单元重新排队，成功结果计为可复用）
          </label>
          <div class="sm:col-span-2 lg:col-span-3">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="batchLoader.loading.value">预演</button>
          </div>
        </form>

        <ErrorNotice v-if="batchFailure" :error="batchFailure" title="批次预演/提交失败" />

        <div v-if="preview" class="rounded bg-base-200 p-3 text-sm">
          <div class="grid grid-cols-2 gap-x-6 gap-y-1 sm:grid-cols-6">
            <span class="text-base-content/60">适用的活跃资产</span><span>{{ formatNumber(preview.eligible_assets) }}</span>
            <span class="text-base-content/60">待处理单元</span><span>{{ formatNumber(preview.pending_units) }}</span>
            <span class="text-base-content/60">可复用单元</span><span>{{ formatNumber(preview.reusable_units) }}</span>
            <span class="text-base-content/60">受限单元</span><span>{{ formatNumber(preview.restricted_units) }}</span>
            <span class="text-base-content/60">预计调用</span><span>{{ formatNumber(preview.estimated_calls) }}</span>
            <span class="text-base-content/60">预计费用</span><span>{{ formatCents(preview.estimated_cost_cents) }}</span>
          </div>
          <div v-if="preview.wait_reason" class="mt-2 text-warning">
            存在受限单元且没有可派发单元，等待原因：{{ label(WAIT_REASON_LABELS, preview.wait_reason) }}。受限单元会留在队列里等待条件满足。
          </div>
          <div v-if="preview.excluded.length" class="mt-2 text-xs">
            排除 {{ preview.excluded.length }} 个资产：
            <span v-for="item in preview.excluded.slice(0, 10)" :key="item.asset_id" class="mr-2 font-mono">{{ shortId(item.asset_id) }}（{{ item.reason }}）</span>
            <span v-if="preview.excluded.length > 10">…</span>
          </div>
          <div class="mt-3 flex flex-wrap items-center gap-2">
            <button type="button" class="btn btn-primary btn-sm" :disabled="busy || preview.pending_units + preview.restricted_units === 0" @click="confirming = true">
              提交批次
            </button>
            <span v-if="preview.pending_units + preview.restricted_units === 0" class="text-xs text-base-content/60">没有可提交的单元。</span>
          </div>
          <div v-if="submitted" class="mt-3 rounded border border-success bg-success/10 p-2">
            已提交：任务
            <button type="button" class="link link-hover font-mono" @click="openJob(submitted.job_id)">{{ submitted.job_id }}</button>
            · 单元 {{ submitted.unit_count }}（复用 {{ submitted.reused_count }}）· 预计 {{ formatCents(submitted.estimated_cost_cents) }}
          </div>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">当日用量</h2>
        <div class="flex flex-wrap items-center gap-2">
          <input v-model="usageDay" type="date" class="input input-sm" />
          <button type="button" class="btn btn-sm" :disabled="usageLoader.loading.value" @click="loadUsage">查询</button>
          <span v-if="usage" class="text-xs text-base-content/60">按库时区 {{ usage.timezone }} 划分的预算日</span>
        </div>
        <ErrorNotice v-if="usageLoader.error.value" :error="usageLoader.error.value" title="读取用量失败" />
        <template v-if="usage">
          <div class="grid grid-cols-2 gap-x-6 gap-y-1 text-sm sm:grid-cols-4">
            <span class="text-base-content/60">日预算</span><span>{{ formatCents(usage.daily_budget_cents) }}</span>
            <span class="text-base-content/60">已花费</span><span>{{ formatCents(usage.spent_cents) }}</span>
            <span class="text-base-content/60">已预留</span><span>{{ formatCents(usage.reserved_cents) }}</span>
            <span class="text-base-content/60">剩余</span><span>{{ formatCents(usage.remaining_cents) }}</span>
          </div>
          <div class="text-xs">
            预算使用
            <progress class="progress progress-primary h-2" :value="usagePercent" max="100"></progress>
            {{ usagePercent }}%
          </div>
          <div class="max-h-80 overflow-auto">
            <table class="table table-xs table-pin-header">
              <thead>
                <tr>
                  <th>时间</th>
                  <th>任务</th>
                  <th>资产 / 帧</th>
                  <th>提供方 / 模型</th>
                  <th>费用</th>
                  <th>状态</th>
                  <th>失败原因</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="(entry, index) in usage.entries" :key="`${entry.created_at}:${index}`">
                  <td class="text-xs">{{ formatTime(entry.created_at) }}</td>
                  <td>
                    {{ label(TASK_KIND_LABELS, entry.task_kind) }}
                    <div v-if="entry.job_id" class="font-mono text-xs text-base-content/60">{{ shortId(entry.job_id) }}</div>
                  </td>
                  <td class="text-xs">
                    <button v-if="entry.asset_id" type="button" class="link link-hover font-mono" @click="openAsset(entry.asset_id)">{{ shortId(entry.asset_id) }}</button>
                    <span v-if="entry.frame_key" class="font-mono">{{ entry.frame_key }}</span>
                  </td>
                  <td class="text-xs">{{ entry.provider_id }} / {{ entry.model }}</td>
                  <td>{{ formatCents(entry.cost_cents) }}</td>
                  <td><Badge :text="label(USAGE_STATUS_LABELS, entry.status)" :tone="USAGE_TONE[entry.status] ?? 'neutral'" /></td>
                  <td class="text-xs">{{ entry.failure_reason ?? "" }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
      </div>
    </section>

    <ConfirmDialog
      :open="confirming"
      title="提交分析批次"
      :message="`将按当前策略对 ${formatNumber(preview?.estimated_calls ?? 0)} 个单元发起模型调用，预计费用 ${formatCents(preview?.estimated_cost_cents ?? 0)}；受限单元会等待条件满足。确定提交吗？`"
      confirm-label="提交"
      :busy="busy"
      @confirm="submitConfirmed"
      @cancel="confirming = false"
    />
  </div>
</template>
