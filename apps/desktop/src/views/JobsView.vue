<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from "vue";

import Badge from "../components/ui/Badge.vue";
import ErrorNotice from "../components/ui/ErrorNotice.vue";
import JsonDetails from "../components/ui/JsonDetails.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { getActiveLibraryId } from "../core/transport.ts";
import { formatBytes, formatTime, shortId } from "../core/format.ts";
import { libraryHandoffMatches } from "../core/workspace.ts";
import {
  ASSET_CLASS_LABELS,
  EXPORT_ITEM_STATUS_LABELS,
  JOB_KIND_LABELS,
  JOB_STATUS_LABELS,
  UNIT_STATUS_LABELS,
  WAIT_REASON_LABELS,
  label,
} from "../core/labels.ts";
import type { AnalysisBatchJobResult, JobKind, JobStatus, JobSummary, JobView } from "../core/types/index.ts";
import { events } from "../stores/events.ts";
import { navigation, openAsset, presetBatch } from "../stores/navigation.ts";

const STATUS_TONE = {
  queued: "ghost",
  running: "info",
  succeeded: "success",
  partial: "warning",
  failed: "error",
  cancelled: "neutral",
} as const;
const STATUSES = ["queued", "running", "succeeded", "partial", "failed", "cancelled"] as const;
const KINDS = ["import_commit", "analysis_batch", "export_assets", "save_as"] as const;
const REFRESH_MS = 5000;

const statusFilter = ref<"" | JobStatus>("");
const kindFilter = ref<"" | JobKind>("");
const limit = ref("50");
const autoRefresh = ref(true);
const rows = ref<JobSummary[]>([]);
const cursorStack = ref<string[]>([]);
const nextCursor = ref<string | undefined>(undefined);
const hasMore = ref(false);
const listLoader = useLoader();
const selectedId = ref<string | null>(null);
const detail = ref<JobView | null>(null);
const detailLoader = useLoader();

const viewActive = ref(false);
const hasActive = computed(() => rows.value.some((job) => job.status === "queued" || job.status === "running"));
const libraryId = () => getActiveLibraryId() ?? undefined;

function listParams(cursor?: string): Record<string, unknown> {
  const params: Record<string, unknown> = { limit: Number(limit.value) };
  if (statusFilter.value) params.status = statusFilter.value;
  if (kindFilter.value) params.kind = kindFilter.value;
  if (cursor) params.cursor = cursor;
  return params;
}

async function loadPage(cursor?: string): Promise<void> {
  const result = await listLoader.run(() => api.jobsList(listParams(cursor), libraryId()));
  if (!result) return;
  rows.value = result.jobs;
  nextCursor.value = result.next_cursor;
  hasMore.value = result.has_more;
}

function refresh(): Promise<void> {
  const current = cursorStack.value[cursorStack.value.length - 1];
  return loadPage(current);
}

function next(): void {
  if (!nextCursor.value) return;
  cursorStack.value.push(nextCursor.value);
  void loadPage(nextCursor.value);
}

function previous(): void {
  cursorStack.value.pop();
  const current = cursorStack.value[cursorStack.value.length - 1];
  void loadPage(current);
}

function resetToFirst(): void {
  cursorStack.value = [];
  void loadPage();
}

async function open(jobId: string): Promise<void> {
  selectedId.value = jobId;
  const result = await detailLoader.run(() => api.jobsGet(jobId, libraryId()));
  if (result) detail.value = result;
}

const importResult = computed(() => detail.value?.result?.import_commit ?? null);
const analysisResult = computed(() => detail.value?.result?.analysis_batch ?? null);
const exportResult = computed(() => detail.value?.result?.export_assets ?? null);
const saveAsResult = computed(() => detail.value?.result?.save_as ?? null);

/** Prefills a retry batch scoped to the assets that failed in this batch. */
function retryFailed(result: AnalysisBatchJobResult): void {
  const assetIds = [...new Set(result.items.filter((item) => item.status === "failed").map((item) => item.asset_id))];
  presetBatch({ task_kind: result.task_kind, asset_ids: assetIds, retry_failed: true });
}

function consumeOpenJob(): void {
  const jobId = navigation.openJobId;
  if (!jobId) return;
  if (!libraryHandoffMatches(navigation.openJobLibraryId, getActiveLibraryId())) return;
  navigation.openJobId = null;
  navigation.openJobLibraryId = null;
  void open(jobId);
}

onMounted(() => {
  viewActive.value = true;
  void loadPage();
  startTimer();
  consumeOpenJob();
});

watch(
  () => navigation.openJobId,
  () => {
    if (viewActive.value) consumeOpenJob();
  },
);

watch(
  () => events.jobs,
  () => {
    if (!viewActive.value) return;
    void refresh();
    if (selectedId.value) void open(selectedId.value);
  },
);
watch([statusFilter, kindFilter], () => resetToFirst());

// Views stay alive while switched away, so the poller follows visibility.
let timer: ReturnType<typeof setInterval> | null = null;
function startTimer(): void {
  stopTimer();
  timer = setInterval(() => {
    if (autoRefresh.value && hasActive.value) {
      void refresh();
      if (selectedId.value) void open(selectedId.value);
    }
  }, REFRESH_MS);
}
function stopTimer(): void {
  if (timer !== null) {
    clearInterval(timer);
    timer = null;
  }
}
onActivated(() => {
  viewActive.value = true;
  void refresh();
  startTimer();
});
onDeactivated(() => {
  viewActive.value = false;
  stopTimer();
});
onBeforeUnmount(() => {
  viewActive.value = false;
  stopTimer();
});

const progressPercent = computed(() => {
  const progress = detail.value?.progress;
  return progress && progress.total > 0 ? Math.round((progress.completed / progress.total) * 100) : 0;
});

function analysisProblem(item: AnalysisBatchJobResult["items"][number]): string {
  if (item.error) {
    const status = item.error.http_status !== undefined ? `（HTTP ${item.error.http_status}）` : "";
    return `${item.error.message}${status} · ${item.error.reason}`;
  }
  if (item.wait_reason) return `${label(WAIT_REASON_LABELS, item.wait_reason)}（${item.wait_reason}）`;
  return "";
}
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">任务列表</h2>
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <label class="flex items-center gap-1 whitespace-nowrap">
            状态
            <select v-model="statusFilter" class="select select-sm">
              <option value="">全部</option>
              <option v-for="status in STATUSES" :key="status" :value="status">{{ label(JOB_STATUS_LABELS, status) }}</option>
            </select>
          </label>
          <label class="flex items-center gap-1 whitespace-nowrap">
            类型
            <select v-model="kindFilter" class="select select-sm">
              <option value="">全部</option>
              <option v-for="kind in KINDS" :key="kind" :value="kind">{{ label(JOB_KIND_LABELS, kind) }}</option>
            </select>
          </label>
          <label class="flex items-center gap-1 whitespace-nowrap">
            每页
            <select v-model="limit" class="select select-sm" @change="resetToFirst">
              <option value="20">20</option>
              <option value="50">50</option>
              <option value="100">100</option>
              <option value="200">200</option>
            </select>
          </label>
          <label class="flex cursor-pointer items-center gap-1 text-xs whitespace-nowrap">
            <input v-model="autoRefresh" type="checkbox" class="checkbox checkbox-xs" />
            有进行中任务时自动刷新
          </label>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="listLoader.loading.value" @click="refresh">刷新</button>
        </div>
        <ErrorNotice v-if="listLoader.error.value" :error="listLoader.error.value" title="读取任务列表失败" />
        <div class="overflow-auto">
          <table class="table table-sm table-pin-header">
            <thead>
              <tr>
                <th>任务</th>
                <th>类型</th>
                <th>状态</th>
                <th>进度</th>
                <th>创建</th>
                <th>结束</th>
                <th>所有者</th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="rows.length === 0 && !listLoader.loading.value">
                <td colspan="7" class="text-center text-base-content/60">没有任务。</td>
              </tr>
              <tr
                v-for="job in rows"
                :key="job.job_id"
                class="hover cursor-pointer"
                :class="{ 'bg-base-200': job.job_id === selectedId }"
                @click="open(job.job_id)"
              >
                <td class="font-mono text-xs" :title="job.job_id">{{ shortId(job.job_id) }}</td>
                <td>{{ label(JOB_KIND_LABELS, job.kind) }}</td>
                <td><Badge :text="label(JOB_STATUS_LABELS, job.status)" :tone="STATUS_TONE[job.status] ?? 'neutral'" /></td>
                <td class="min-w-32">
                  <div class="text-xs tabular-nums">{{ job.progress.completed }} / {{ job.progress.total }}</div>
                  <progress class="progress progress-primary h-1.5" :value="job.progress.total > 0 ? Math.round((job.progress.completed / job.progress.total) * 100) : 0" max="100"></progress>
                </td>
                <td class="text-xs">{{ formatTime(job.created_at) }}</td>
                <td class="text-xs">{{ formatTime(job.finished_at) }}</td>
                <td class="text-xs">{{ job.owner.kind === "admin" ? "管理员" : `会话 ${shortId(job.owner.session_id)}` }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="flex items-center justify-between text-xs text-base-content/60">
          <span>第 {{ cursorStack.length + 1 }} 页</span>
          <div class="flex gap-2">
            <button type="button" class="btn btn-ghost btn-xs" :disabled="cursorStack.length === 0 || listLoader.loading.value" @click="previous">上一页</button>
            <button type="button" class="btn btn-ghost btn-xs" :disabled="!hasMore || listLoader.loading.value" @click="next">下一页</button>
          </div>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">任务详情</h2>
        <div v-if="!selectedId" class="text-sm text-base-content/60">点击左侧任务查看逐项结果。</div>
        <template v-else>
          <div v-if="detailLoader.loading.value && !detail" class="loading loading-spinner loading-sm"></div>
          <ErrorNotice v-if="detailLoader.error.value" :error="detailLoader.error.value" title="读取任务详情失败" />
          <template v-if="detail">
            <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-sm">
              <span class="text-base-content/60">任务 ID</span><span class="font-mono break-all text-xs">{{ detail.job_id }}</span>
              <span class="text-base-content/60">类型 / 状态</span>
              <span class="flex gap-1">
                {{ label(JOB_KIND_LABELS, detail.kind) }}
                <Badge :text="label(JOB_STATUS_LABELS, detail.status)" :tone="STATUS_TONE[detail.status] ?? 'neutral'" />
              </span>
              <span class="text-base-content/60">进度</span>
              <span>
                <progress class="progress progress-primary h-2" :value="progressPercent" max="100"></progress>
                <span class="text-xs tabular-nums">{{ detail.progress.completed }} / {{ detail.progress.total }}</span>
              </span>
              <span class="text-base-content/60">尝试次数</span><span>{{ detail.attempts }}</span>
              <span class="text-base-content/60">创建 / 开始 / 结束</span>
              <span class="text-xs">{{ formatTime(detail.created_at) }} · {{ formatTime(detail.started_at) }} · {{ formatTime(detail.finished_at) }}</span>
            </div>
            <ErrorNotice v-if="detail.error" :error="detail.error" title="任务级失败" />

            <template v-if="importResult">
              <div class="text-sm">导入提交：成功 {{ importResult.success_count }}，失败 {{ importResult.failure_count }}（草稿 {{ shortId(importResult.draft_id) }}）</div>
              <div class="overflow-auto">
                <table class="table table-xs">
                  <thead>
                    <tr><th>#</th><th>来源</th><th>结果</th><th>资产</th></tr>
                  </thead>
                  <tbody>
                    <tr v-for="item in importResult.items" :key="item.index">
                      <td>{{ item.index }}</td>
                      <td class="font-mono text-xs">{{ item.source }}</td>
                      <td>
                        <Badge :text="item.ok ? '成功' : '失败'" :tone="item.ok ? 'success' : 'error'" />
                        <ErrorNotice v-if="item.error" :error="item.error" compact />
                      </td>
                      <td class="text-xs">
                        <button v-if="item.asset_id" type="button" class="link link-hover font-mono" @click="openAsset(item.asset_id)">
                          {{ shortId(item.asset_id) }}
                        </button>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </template>

            <template v-if="analysisResult">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <span>{{ label({ semantic_analysis: "语义分析", text_embedding: "文本向量", visual_embedding: "视觉向量", ocr: "画面文字" }, analysisResult.task_kind) }}批次</span>
                <Badge :text="`单元 ${analysisResult.counts.total}`" tone="ghost" />
                <Badge :text="`成功 ${analysisResult.counts.succeeded}`" tone="success" />
                <Badge :text="`失败 ${analysisResult.counts.failed}`" tone="error" />
                <Badge :text="`等待 ${analysisResult.counts.waiting}`" tone="warning" />
                <Badge :text="`复用 ${analysisResult.counts.reused}`" tone="info" />
                <button
                  type="button"
                  class="btn btn-outline btn-sm"
                  :disabled="!analysisResult.items.some((item) => item.status === 'failed')"
                  title="跳转到“分析进度”，按本批次失败项的资产预填“仅重试失败项”"
                  @click="retryFailed(analysisResult)"
                >
                  重试失败项
                </button>
              </div>
              <div v-if="analysisResult.items_truncated" class="text-xs text-warning">结果只保留前 200 个单元。</div>
              <div class="max-h-96 overflow-auto">
                <table class="table table-xs table-pin-header">
                  <thead>
                    <tr><th>资产</th><th>帧</th><th>状态</th><th>等待 / 失败原因</th><th>提供方 / 模型</th></tr>
                  </thead>
                  <tbody>
                    <tr v-for="(item, index) in analysisResult.items" :key="`${item.asset_id}:${item.frame_key ?? '-'}:${index}`">
                      <td>
                        <button type="button" class="link link-hover font-mono text-xs" @click="openAsset(item.asset_id)">{{ shortId(item.asset_id) }}</button>
                      </td>
                      <td class="font-mono text-xs">{{ item.frame_key ?? "—" }}</td>
                      <td><Badge :text="label(UNIT_STATUS_LABELS, item.status)" :tone="item.status === 'succeeded' ? 'success' : item.status === 'failed' ? 'error' : 'warning'" /></td>
                      <td class="max-w-72 text-xs break-words">{{ analysisProblem(item) }}</td>
                      <td class="text-xs">{{ item.provider_id ?? "—" }}{{ item.model ? ` / ${item.model}` : "" }}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </template>

            <template v-if="exportResult">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <span>导出交付</span>
                <Badge
                  :text="exportResult.aborted ? '全有或全无中止（未发布）' : '已交付'"
                  :tone="exportResult.aborted ? 'error' : 'success'"
                />
                <Badge :text="`成功 ${exportResult.success_count} / 失败 ${exportResult.failure_count}`" tone="ghost" />
                <span class="font-mono text-xs" :title="exportResult.delivery_id">交付 {{ shortId(exportResult.delivery_id) }}</span>
              </div>
              <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs">
                <span class="text-base-content/60">目标目录</span><span class="break-all font-mono">{{ exportResult.target_path }}</span>
                <span class="text-base-content/60">清单 SHA-256</span>
                <span class="break-all font-mono">{{ exportResult.manifest_sha256 || "（未发布）" }}</span>
                <span class="text-base-content/60">清单字节</span><span>{{ formatBytes(exportResult.manifest_size_bytes) }}</span>
              </div>
              <div class="max-h-80 overflow-auto">
                <table class="table table-xs table-pin-header">
                  <thead>
                    <tr><th>#</th><th>资产</th><th>绑定版本</th><th>结果</th><th>输出数</th><th>输出字节</th><th>错误</th></tr>
                  </thead>
                  <tbody>
                    <tr v-for="item in exportResult.items" :key="item.index">
                      <td>{{ item.index }}</td>
                      <td>
                        <button type="button" class="link link-hover font-mono text-xs" :title="item.asset_id" @click="openAsset(item.asset_id)">
                          {{ shortId(item.asset_id) }}
                        </button>
                      </td>
                      <td class="font-mono text-xs" :title="item.version_id">{{ shortId(item.version_id) }}</td>
                      <td>
                        <Badge
                          :text="label(EXPORT_ITEM_STATUS_LABELS, item.status) || item.status"
                          :tone="item.ok ? 'success' : 'error'"
                        />
                      </td>
                      <td>{{ item.output_count }}</td>
                      <td>{{ item.output_bytes }}</td>
                      <td class="max-w-64">
                        <ErrorNotice v-if="item.error" :error="item.error" compact />
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
              <div class="text-xs text-base-content/60">
                全有或全无发布：任一项失败会中止并不发布目标文件或清单；交付记录可在“设置 > 导出与交付”查看。
              </div>
            </template>

            <template v-if="saveAsResult">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <span>另存为新资产</span>
                <Badge :text="label(ASSET_CLASS_LABELS, saveAsResult.asset_class)" tone="ghost" />
                <button type="button" class="btn btn-primary btn-xs" @click="openAsset(saveAsResult.asset_id)">
                  打开新资产 {{ shortId(saveAsResult.asset_id) }}
                </button>
              </div>
              <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs">
                <span class="text-base-content/60">新资产 ID</span><span class="break-all font-mono">{{ saveAsResult.asset_id }}</span>
                <span class="text-base-content/60">新版本 ID</span><span class="break-all font-mono">{{ saveAsResult.version_id }}</span>
                <span class="text-base-content/60">来源资产</span>
                <span>
                  <button type="button" class="link link-hover font-mono" @click="openAsset(saveAsResult.source_asset_id)">
                    {{ saveAsResult.source_asset_id }}
                  </button>
                </span>
                <span class="text-base-content/60">来源版本 ID</span><span class="break-all font-mono">{{ saveAsResult.source_version_id }}</span>
                <span class="text-base-content/60">帧槽位 / 文件引用</span><span>{{ saveAsResult.frame_count }} / {{ saveAsResult.file_count }}</span>
                <span class="text-base-content/60">新写入 Blob / 总字节</span>
                <span>{{ saveAsResult.created_blob_count }} / {{ formatBytes(saveAsResult.total_bytes) }}</span>
              </div>
            </template>

            <JsonDetails :value="detail" label="查看完整任务 JSON" />
          </template>
        </template>
      </div>
    </section>
  </div>
</template>
