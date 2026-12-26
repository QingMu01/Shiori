<script setup lang="ts">
import { computed } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { shortId } from "../../core/format.ts";
import { JOB_STATUS_LABELS, label } from "../../core/labels.ts";
import type { ApiError, ImportCommitJobResult, JobStatus } from "../../core/types/index.ts";
import { openAsset, openJob } from "../../stores/navigation.ts";
import { isTerminalJobStatus, uploadDisplayName } from "./importWizard.ts";
import type { ImportJobState, ImportWizard } from "./useImportWizard.ts";

const { wizard } = defineProps<{ wizard: ImportWizard }>();

const jobs = computed(() => wizard.jobs);

function stateTerminal(state: ImportJobState): boolean {
  if (state.error) return true;
  return state.job !== null && isTerminalJobStatus(state.job.status);
}

const allDone = computed(() => jobs.value.length > 0 && jobs.value.every(stateTerminal));
const totalProgress = computed(() =>
  jobs.value.reduce((sum, state) => sum + (state.job?.progress.total ?? 0), 0),
);
const completedProgress = computed(() =>
  jobs.value.reduce((sum, state) => sum + (state.job?.progress.completed ?? 0), 0),
);
const progressPercent = computed(() => {
  if (totalProgress.value <= 0) return 0;
  return Math.min(100, Math.round((completedProgress.value / totalProgress.value) * 100));
});
const firstJobError = computed<ApiError | null>(
  () => jobs.value.find((state) => state.error)?.error ?? null,
);

const totals = computed(() => {
  let success = 0;
  let failure = 0;
  let hasResult = false;
  for (const state of jobs.value) {
    const result = state.job?.result?.import_commit;
    if (!result) continue;
    hasResult = true;
    success += result.success_count;
    failure += result.failure_count;
  }
  return { success, failure, hasResult };
});

const overallStatus = computed<JobStatus | null>(() => {
  if (jobs.value.length === 0) return null;
  if (!allDone.value) {
    const active = jobs.value.find(
      (state) => state.job !== null && !isTerminalJobStatus(state.job.status),
    );
    return active?.job?.status ?? "queued";
  }
  if (jobs.value.some((state) => state.error)) return "failed";
  const statuses = jobs.value
    .map((state) => state.job?.status)
    .filter((status): status is JobStatus => status !== undefined);
  if (statuses.some((status) => status === "failed" || status === "cancelled")) {
    return totals.value.success > 0 ? "partial" : "failed";
  }
  if (statuses.some((status) => status === "partial")) return "partial";
  return "succeeded";
});

const overallStatusText = computed(() =>
  overallStatus.value ? label(JOB_STATUS_LABELS, overallStatus.value) : "",
);
const overallStatusTone = computed(() =>
  overallStatus.value ? jobStatusTone(overallStatus.value) : "ghost",
);

function jobStatusTone(value: JobStatus): "ghost" | "info" | "success" | "warning" | "error" | "neutral" {
  switch (value) {
    case "queued":
      return "ghost";
    case "running":
      return "info";
    case "succeeded":
      return "success";
    case "partial":
      return "warning";
    case "failed":
      return "error";
    default:
      return "neutral";
  }
}

function resultFor(state: ImportJobState): ImportCommitJobResult | null {
  return state.job?.result?.import_commit ?? null;
}

function rowTitle(state: ImportJobState, localIndex: number, source: string): string {
  const item = wizard.itemForBatchLocal(state.batchIndex, localIndex);
  if (!item) return source;
  return item.title.trim() || uploadDisplayName(item.uploadFile);
}

function jobProgressPercent(state: ImportJobState): number {
  const job = state.job;
  if (!job || job.progress.total <= 0) return 0;
  return Math.min(100, Math.round((job.progress.completed / job.progress.total) * 100));
}

const firstAssetId = computed<string | null>(() => {
  for (const state of jobs.value) {
    const result = state.job?.result?.import_commit;
    if (!result) continue;
    const ok = result.items.find((item) => item.ok && item.asset_id);
    if (ok?.asset_id) return ok.asset_id;
  }
  return null;
});

const failed = computed(() => {
  if (!allDone.value) return false;
  if (totals.value.failure > 0) return true;
  return jobs.value.some(
    (state) =>
      state.job !== null &&
      (state.job.status === "failed" ||
        state.job.status === "partial" ||
        state.job.status === "cancelled"),
  );
});

function openFirstAsset(): void {
  const id = firstAssetId.value;
  if (id) openAsset(id);
}

function openAssetById(assetId: string | undefined): void {
  if (assetId) openAsset(assetId);
}

function openJobById(jobId: string): void {
  openJob(jobId);
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-4">
        <div class="flex flex-wrap items-center gap-2">
          <h2 class="card-title text-base">导入任务</h2>
          <Badge v-if="overallStatus" :text="overallStatusText" :tone="overallStatusTone" />
          <span v-if="jobs.length > 1" class="badge badge-ghost badge-sm">
            分批导入 · {{ jobs.length }} 批
          </span>
          <span v-if="totalProgress > 0" class="text-xs tabular-nums">
            {{ completedProgress }} / {{ totalProgress }}
          </span>
          <div class="ml-auto flex flex-wrap items-center gap-1">
            <button
              type="button"
              class="btn btn-ghost btn-xs"
              :disabled="wizard.jobLoading"
              @click="wizard.refreshCurrentJob()"
            >
              刷新
            </button>
          </div>
        </div>

        <div v-if="!allDone && jobs.length > 0" class="flex flex-col gap-2">
          <div class="flex items-center gap-2 text-sm">
            <span class="loading loading-spinner loading-sm"></span>
            <span>
              {{ jobs.length > 1 ? "分批导入任务正在后台执行…" : "导入任务正在后台执行…" }}
            </span>
          </div>
          <progress
            v-if="totalProgress > 0"
            class="progress progress-primary h-1.5 w-full"
            :value="progressPercent"
            max="100"
          ></progress>
          <p class="text-xs text-base-content/60">
            任务在后台执行，可以离开本页，稍后在“待处理 > 任务”查看结果。
          </p>
        </div>

        <ErrorNotice v-if="firstJobError" :error="firstJobError" title="读取任务失败" />

        <div v-if="totals.hasResult" class="grid gap-2 sm:grid-cols-3">
          <div class="rounded border border-base-300 p-3">
            <div class="text-xs text-base-content/60">导入成功</div>
            <div class="text-xl font-semibold text-success tabular-nums">
              {{ totals.success }}
            </div>
          </div>
          <div class="rounded border border-base-300 p-3">
            <div class="text-xs text-base-content/60">导入失败</div>
            <div
              class="text-xl font-semibold tabular-nums"
              :class="totals.failure > 0 ? 'text-error' : ''"
            >
              {{ totals.failure }}
            </div>
          </div>
          <div class="rounded border border-base-300 p-3">
            <div class="text-xs text-base-content/60">分批任务</div>
            <div class="mt-1">
              <Badge :text="overallStatusText || '—'" :tone="overallStatusTone" />
            </div>
          </div>
        </div>

        <div
          v-for="state in jobs"
          :key="state.jobId"
          class="flex flex-col gap-2 rounded-box border border-base-300 p-3"
        >
          <div class="flex flex-wrap items-center gap-2">
            <span class="badge badge-ghost badge-sm">第 {{ state.batchIndex + 1 }} 批</span>
            <span class="font-mono text-xs text-base-content/60" :title="state.jobId">
              {{ shortId(state.jobId) }}
            </span>
            <Badge
              v-if="state.job"
              :text="label(JOB_STATUS_LABELS, state.job.status)"
              :tone="jobStatusTone(state.job.status)"
            />
            <span v-if="state.job" class="text-xs tabular-nums">
              {{ state.job.progress.completed }} / {{ state.job.progress.total }}
            </span>
            <div class="ml-auto flex items-center gap-1">
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="!state.jobId"
                @click="openJobById(state.jobId)"
              >
                查看任务
              </button>
            </div>
          </div>
          <progress
            v-if="state.job && !stateTerminal(state)"
            class="progress progress-primary h-1.5 w-full"
            :value="jobProgressPercent(state)"
            max="100"
          ></progress>
          <ErrorNotice v-if="state.error" :error="state.error" title="读取任务失败" compact />
          <ErrorNotice v-if="state.job?.error" :error="state.job.error" title="任务级失败" compact />
          <template v-if="resultFor(state)">
            <div class="overflow-x-auto">
              <table class="table table-sm">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>素材</th>
                    <th>结果</th>
                    <th>资产</th>
                  </tr>
                </thead>
                <tbody>
                  <tr v-for="item in resultFor(state)!.items" :key="item.index">
                    <td class="tabular-nums">{{ item.index + 1 }}</td>
                    <td>
                      <div class="text-sm font-medium">
                        {{ rowTitle(state, item.index, item.source) }}
                      </div>
                      <div class="font-mono text-[11px] text-base-content/50">{{ item.source }}</div>
                    </td>
                    <td>
                      <Badge :text="item.ok ? '成功' : '失败'" :tone="item.ok ? 'success' : 'error'" />
                      <ErrorNotice v-if="item.error" :error="item.error" compact class="mt-1" />
                    </td>
                    <td class="min-w-40">
                      <button
                        v-if="item.asset_id"
                        type="button"
                        class="link link-hover text-left font-mono text-xs break-all"
                        :title="item.asset_id"
                        @click="openAssetById(item.asset_id)"
                      >
                        {{ item.asset_id }}
                      </button>
                      <span v-else class="text-xs text-base-content/40">—</span>
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          </template>
          <div v-else-if="stateTerminal(state) && !state.error" class="alert alert-error alert-soft text-sm">
            <div>导入任务已结束，但没有返回逐项结果；请在任务页查看详情。</div>
          </div>
        </div>

        <div v-if="allDone" class="flex flex-wrap items-center gap-2 border-t border-base-300 pt-3">
          <button v-if="firstAssetId" type="button" class="btn btn-primary btn-sm" @click="openFirstAsset">
            打开素材
          </button>
          <button type="button" class="btn btn-ghost btn-sm" @click="wizard.continueImport()">
            {{ failed ? "重新选择文件" : "继续导入" }}
          </button>
          <span v-if="failed" class="text-xs text-base-content/60">
            提交时上传内容已被使用；继续导入需要重新选择文件。
          </span>
          <span v-else-if="firstJobError" class="text-xs text-base-content/60">
            读取任务失败；请点击“刷新”重试后再查看结果。
          </span>
          <span v-else-if="firstAssetId" class="text-xs text-base-content/60">
            可以打开第一个成功导入的素材，或继续导入下一批文件。
          </span>
        </div>
      </div>
    </section>
  </div>
</template>
