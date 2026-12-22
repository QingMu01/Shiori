<script setup lang="ts">
import { computed } from "vue";

import Badge from "../Badge.vue";
import ErrorNotice from "../ErrorNotice.vue";
import { shortId } from "../../core/format.ts";
import { defaultAssetTitle } from "../../core/importSources.ts";
import { JOB_STATUS_LABELS, label } from "../../core/labels.ts";
import type { ApiError, ImportCommitJobResult, JobStatus } from "../../core/types.ts";
import { openAsset, openJob } from "../../stores/navigation.ts";
import { isTerminalJobStatus } from "./importWizard.ts";
import type { ImportWizard } from "./useImportWizard.ts";

const { wizard } = defineProps<{ wizard: ImportWizard }>();

const job = computed(() => wizard.job);
const jobId = computed(() => wizard.jobId);
const status = computed<JobStatus | null>(() => job.value?.status ?? null);
const terminal = computed(() => status.value !== null && isTerminalJobStatus(status.value));
const result = computed<ImportCommitJobResult | null>(
  () => job.value?.result?.import_commit ?? null,
);
const progressPercent = computed(() => {
  const current = job.value;
  if (!current || current.progress.total <= 0) return 0;
  return Math.min(100, Math.round((current.progress.completed / current.progress.total) * 100));
});
const succeededItems = computed(
  () => result.value?.items.filter((item) => item.ok && item.asset_id) ?? [],
);
const firstAssetId = computed(() => succeededItems.value[0]?.asset_id ?? null);
const failed = computed(() => status.value === "failed" || status.value === "cancelled");
const jobError = computed<ApiError | null>(() => wizard.jobError);
const jobFailure = computed<ApiError | null>(() => job.value?.error ?? null);
const statusText = computed(() =>
  status.value ? label(JOB_STATUS_LABELS, status.value) : "",
);
const statusTone = computed<"ghost" | "info" | "success" | "warning" | "error" | "neutral">(
  () => (status.value ? jobStatusTone(status.value) : "ghost"),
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

function titleForSource(source: string): string {
  const match = wizard.items.find((item) => item.uploadFile.path === source);
  if (match && match.title.trim()) return match.title.trim();
  return defaultAssetTitle(source);
}

function openFirstAsset(): void {
  const id = firstAssetId.value;
  if (id) openAsset(id);
}

function openAssetById(assetId: string | undefined): void {
  if (assetId) openAsset(assetId);
}

function openJobView(): void {
  if (jobId.value) openJob(jobId.value);
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-4">
        <div class="flex flex-wrap items-center gap-2">
          <h2 class="card-title text-base">导入任务</h2>
          <Badge v-if="status" :text="statusText" :tone="statusTone" />
          <span v-if="job" class="text-xs tabular-nums">
            {{ job.progress.completed }} / {{ job.progress.total }}
          </span>
          <span v-if="jobId" class="font-mono text-xs text-base-content/60" :title="jobId">
            {{ shortId(jobId) }}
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
            <button type="button" class="btn btn-ghost btn-xs" :disabled="!jobId" @click="openJobView">
              查看任务
            </button>
          </div>
        </div>

        <div v-if="!terminal" class="flex flex-col gap-2">
          <div class="flex items-center gap-2 text-sm">
            <span class="loading loading-spinner loading-sm"></span>
            <span>{{ status ? `导入任务${statusText}…` : "正在提交导入任务…" }}</span>
          </div>
          <progress
            v-if="job"
            class="progress progress-primary h-1.5 w-full"
            :value="job.progress.total > 0 ? progressPercent : undefined"
            max="100"
          ></progress>
          <p class="text-xs text-base-content/60">
            任务在后台执行，可以离开本页，稍后在“待处理 > 任务”查看结果。
          </p>
        </div>

        <ErrorNotice v-if="jobError" :error="jobError" title="读取任务失败" />
        <ErrorNotice v-if="jobFailure" :error="jobFailure" title="任务级失败" />

        <template v-if="result">
          <div class="grid gap-2 sm:grid-cols-3">
            <div class="rounded border border-base-300 p-3">
              <div class="text-xs text-base-content/60">导入成功</div>
              <div class="text-xl font-semibold text-success tabular-nums">
                {{ result.success_count }}
              </div>
            </div>
            <div class="rounded border border-base-300 p-3">
              <div class="text-xs text-base-content/60">导入失败</div>
              <div
                class="text-xl font-semibold tabular-nums"
                :class="result.failure_count > 0 ? 'text-error' : ''"
              >
                {{ result.failure_count }}
              </div>
            </div>
            <div class="rounded border border-base-300 p-3">
              <div class="text-xs text-base-content/60">任务状态</div>
              <div class="mt-1">
                <Badge :text="statusText || '—'" :tone="statusTone" />
              </div>
            </div>
          </div>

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
                <tr v-for="item in result.items" :key="item.index">
                  <td class="tabular-nums">{{ item.index + 1 }}</td>
                  <td>
                    <div class="text-sm font-medium">{{ titleForSource(item.source) }}</div>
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
        <div v-else-if="terminal" class="alert alert-error alert-soft text-sm">
          <div>导入任务已结束，但没有返回逐项结果；请在任务页查看详情。</div>
        </div>

        <div v-if="terminal" class="flex flex-wrap items-center gap-2 border-t border-base-300 pt-3">
          <button v-if="firstAssetId" type="button" class="btn btn-primary btn-sm" @click="openFirstAsset">
            打开素材
          </button>
          <button type="button" class="btn btn-outline btn-sm" :disabled="!jobId" @click="openJobView">
            查看任务
          </button>
          <button type="button" class="btn btn-ghost btn-sm" @click="wizard.continueImport()">
            {{ failed ? "重新选择文件" : "继续导入" }}
          </button>
          <span v-if="failed" class="text-xs text-base-content/60">
            提交时上传内容已被使用；继续导入需要重新选择文件。
          </span>
          <span v-else-if="firstAssetId" class="text-xs text-base-content/60">
            可以打开第一个成功导入的素材，或继续导入下一批文件。
          </span>
        </div>
      </div>
    </section>
  </div>
</template>
