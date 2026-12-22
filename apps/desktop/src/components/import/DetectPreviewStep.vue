<script setup lang="ts">
import { computed } from "vue";

import Badge from "../Badge.vue";
import ErrorNotice from "../ErrorNotice.vue";
import { formatBytes, formatTime, shortId } from "../../core/format.ts";
import {
  BACKGROUND_LABELS,
  DETECT_SOURCE_LABELS,
  FRAME_MODE_LABELS,
  label,
  warningLabel,
} from "../../core/labels.ts";
import type { ApiError, CoreWarning } from "../../core/types.ts";
import FrameStructureEditor from "./FrameStructureEditor.vue";
import ImportDraftPreview from "./ImportDraftPreview.vue";
import {
  PREVIEW_BACKGROUNDS,
  summarizeFrameStructure,
  uploadDisplayName,
  type ImportWizardItem,
} from "./importWizard.ts";
import type { ImportWizard } from "./useImportWizard.ts";

const { wizard } = defineProps<{ wizard: ImportWizard }>();

const selectedItem = computed(() => wizard.selectedItem);
const activeItem = computed<ImportWizardItem>(() => {
  const item = selectedItem.value ?? wizard.items[0];
  if (!item) throw new Error("导入向导没有选中的文件");
  return item;
});
const selectedPlanItem = computed(() => wizard.selectedPlanItem);
const selectedDraft = computed(() => wizard.selectedDraft);

function activeCandidate(item: ImportWizardItem) {
  return (
    item.candidates.find((candidate) => candidate.candidate_id === item.selectedCandidateId) ?? null
  );
}

const selectedCandidate = computed(() => activeCandidate(activeItem.value));

const selectedWarnings = computed<CoreWarning[]>(() => {
  const out: CoreWarning[] = [];
  const seen = new Set<string>();
  const add = (warnings: readonly CoreWarning[] | undefined): void => {
    for (const warning of warnings ?? []) {
      const key = `${warning.code}:${warning.message}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(warning);
    }
  };
  add(selectedCandidate.value?.warnings);
  add(selectedPlanItem.value?.warnings);
  return out;
});

const selectedPlanFailed = computed(
  () => selectedPlanItem.value !== null && !selectedPlanItem.value.ok,
);
const selectedPlanError = computed<ApiError | null>(() => {
  const entry = selectedPlanItem.value;
  if (!entry || entry.ok) return null;
  return entry.error ?? null;
});

const structureSummaryText = computed(() => {
  const draft = selectedDraft.value;
  if (draft) return summarizeFrameStructure(draft.frame_structure_summary);
  const candidate = selectedCandidate.value;
  if (candidate) return summarizeFrameStructure(candidate.frame_structure_summary);
  return label(FRAME_MODE_LABELS, activeItem.value.frameForm.mode) || "单张图片";
});

const nextHint = computed(() => {
  if (wizard.detectingCount > 0) return "正在识别帧结构…";
  if (wizard.hasLocalIssues) return "请先修正当前条目的帧结构字段。";
  if (wizard.planLoading) return "正在生成草稿预览…";
  if (wizard.planError) return "预演失败，请刷新预演或重新选择文件。";
  if (wizard.planResult && !wizard.planReady) return "有条目未通过预演，请检查红字提示。";
  if (wizard.planStale) return "内容已修改，正在重新预演…";
  if (!wizard.planResult) return "即将生成草稿预览…";
  return "";
});

function itemModeSummary(item: ImportWizardItem): string {
  if (item.detecting) return "正在识别…";
  if (item.detectError) return "识别失败，使用单张图片";
  const candidate = activeCandidate(item);
  if (candidate) return `${label(FRAME_MODE_LABELS, item.frameForm.mode)} · ${candidate.label}`;
  return label(FRAME_MODE_LABELS, item.frameForm.mode) || "单图";
}

function planFailed(index: number): boolean {
  const entry = wizard.planItemFor(index);
  return entry !== null && !entry.ok;
}

function itemWarningCount(item: ImportWizardItem, index: number): number {
  const candidateWarnings = activeCandidate(item)?.warnings.length ?? 0;
  const planWarnings = wizard.planItemFor(index)?.warnings.length ?? 0;
  return Math.max(candidateWarnings, planWarnings);
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <section
      v-if="wizard.detectingCount > 0 || wizard.uploadExpiresAt"
      class="card bg-base-100 shadow-sm"
    >
      <div class="card-body gap-2 py-3">
        <div class="flex flex-wrap items-center gap-3 text-xs">
          <span v-if="wizard.detectingCount > 0" class="flex items-center gap-2">
            <span class="loading loading-spinner loading-xs"></span>
            正在识别帧结构（{{ wizard.items.length - wizard.detectingCount }} / {{ wizard.items.length }}）…
          </span>
          <span v-if="wizard.uploadExpiresAt" class="text-base-content/60">
            上传会话有效期至 {{ formatTime(wizard.uploadExpiresAt) }}
          </span>
        </div>
        <progress
          v-if="wizard.detectingCount > 0"
          class="progress progress-primary h-1.5 w-full"
          :value="wizard.items.length - wizard.detectingCount"
          :max="wizard.items.length"
        ></progress>
      </div>
    </section>

    <div class="grid min-w-0 gap-4 xl:grid-cols-[minmax(0,17rem)_minmax(0,1fr)]">
      <section class="card min-w-0 bg-base-100 shadow-sm">
        <div class="card-body gap-2 p-3">
          <div class="flex items-center justify-between gap-2 px-1">
            <h2 class="text-sm font-medium">已上传文件</h2>
            <span class="text-xs text-base-content/60">{{ wizard.items.length }} 个</span>
          </div>
          <ul class="flex max-h-[34rem] flex-col gap-1 overflow-auto">
            <li v-for="(item, index) in wizard.items" :key="`${item.uploadFile.path}:${index}`">
              <button
                type="button"
                class="flex w-full min-w-0 flex-col gap-1 rounded border p-2 text-left transition-colors"
                :class="
                  index === wizard.selectedIndex
                    ? 'border-primary bg-primary/5'
                    : 'border-base-300 hover:bg-base-200/50'
                "
                @click="wizard.selectItem(index)"
              >
                <div class="flex min-w-0 items-center gap-2">
                  <span v-if="item.detecting" class="loading loading-spinner loading-xs shrink-0"></span>
                  <span
                    v-else
                    class="badge badge-xs shrink-0"
                    :class="item.detectError || planFailed(index) ? 'badge-error' : 'badge-ghost'"
                  >
                    {{ item.detectError ? "识别失败" : planFailed(index) ? "需检查" : "就绪" }}
                  </span>
                  <span
                    class="min-w-0 flex-1 truncate text-sm font-medium"
                    :title="uploadDisplayName(item.uploadFile)"
                  >
                    {{ uploadDisplayName(item.uploadFile) }}
                  </span>
                  <span class="shrink-0 text-[11px] text-base-content/60">
                    {{ formatBytes(item.uploadFile.size_bytes) }}
                  </span>
                </div>
                <div class="truncate text-xs text-base-content/70">{{ itemModeSummary(item) }}</div>
                <div v-if="itemWarningCount(item, index) > 0" class="text-[11px] text-warning">
                  {{ itemWarningCount(item, index) }} 条提示
                </div>
              </button>
            </li>
          </ul>
        </div>
      </section>

      <div v-if="selectedItem" class="flex min-w-0 flex-col gap-4">
        <section class="card min-w-0 bg-base-100 shadow-sm">
          <div class="card-body gap-3">
            <div class="min-w-0">
              <h2 class="truncate text-base font-semibold" :title="uploadDisplayName(activeItem.uploadFile)">
                {{ uploadDisplayName(activeItem.uploadFile) }}
              </h2>
              <div class="truncate font-mono text-[11px] text-base-content/50" :title="activeItem.uploadFile.path">
                {{ activeItem.uploadFile.path }}
              </div>
            </div>

            <div class="flex flex-col gap-2">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <h3 class="text-sm font-medium">识别结果</h3>
                <span class="text-xs text-base-content/60">选择一个方案，或直接使用单张图片</span>
              </div>

              <div v-if="activeItem.detecting" class="flex items-center gap-2 text-sm text-base-content/70">
                <span class="loading loading-spinner loading-xs"></span>
                正在识别帧结构…
              </div>

              <template v-if="activeItem.detectError">
                <ErrorNotice :error="activeItem.detectError" title="自动识别失败，已先使用单张图片" compact />
                <div class="flex flex-wrap items-center gap-2">
                  <button type="button" class="btn btn-outline btn-xs" @click="wizard.retryDetect(activeItem)">
                    重试识别
                  </button>
                  <span class="text-xs text-base-content/60">也可以直接使用单张图片并手动微调。</span>
                </div>
              </template>

              <div v-if="activeItem.candidates.length > 0" class="flex flex-col gap-2">
                <button
                  v-for="candidate in activeItem.candidates"
                  :key="candidate.candidate_id"
                  type="button"
                  class="flex w-full flex-col gap-1 rounded border p-2 text-left transition-colors"
                  :class="
                    activeItem.selectedCandidateId === candidate.candidate_id
                      ? 'border-primary bg-primary/5'
                      : 'border-base-300 hover:border-primary/50'
                  "
                  @click="wizard.applyCandidate(activeItem, candidate)"
                >
                  <span class="flex flex-wrap items-center gap-2 text-sm">
                    <span class="font-medium">{{ candidate.label }}</span>
                    <Badge :text="label(DETECT_SOURCE_LABELS, candidate.source_kind)" tone="ghost" />
                    <span class="text-xs tabular-nums">
                      置信度 {{ Math.round(candidate.confidence * 100) }}%
                    </span>
                    <span
                      v-if="activeItem.selectedCandidateId === candidate.candidate_id"
                      class="badge badge-primary badge-xs ml-auto"
                    >
                      当前采用
                    </span>
                  </span>
                  <span class="text-xs text-base-content/70">
                    {{ summarizeFrameStructure(candidate.frame_structure_summary) }}
                  </span>
                  <span
                    v-for="(warning, index) in candidate.warnings"
                    :key="`${warning.code}:${index}`"
                    class="text-xs text-warning"
                  >
                    {{ warningLabel(warning.code) }}：{{ warning.message }}
                  </span>
                </button>
              </div>

              <button
                type="button"
                class="flex w-full items-center gap-2 rounded border p-2 text-left transition-colors"
                :class="
                  activeItem.selectedCandidateId === '' && activeItem.frameForm.mode === 'single'
                    ? 'border-primary bg-primary/5'
                    : 'border-base-300 hover:border-primary/50'
                "
                @click="wizard.useSingle(activeItem)"
              >
                <span class="text-sm font-medium">使用单张图片</span>
                <span class="min-w-0 flex-1 truncate text-xs text-base-content/60">
                  整个文件作为一张静态图或单帧素材
                </span>
                <span
                  v-if="activeItem.selectedCandidateId === '' && activeItem.frameForm.mode === 'single'"
                  class="badge badge-primary badge-xs shrink-0"
                >
                  当前采用
                </span>
              </button>
            </div>

            <div class="flex flex-col gap-2 border-t border-base-300 pt-3">
              <div class="flex flex-wrap items-center gap-2 text-sm">
                <span class="font-medium">帧结构摘要</span>
                <span class="text-xs text-base-content/70">{{ structureSummaryText }}</span>
              </div>
              <div v-if="selectedWarnings.length" class="alert alert-warning alert-soft text-xs">
                <div>
                  <div class="font-medium">提示</div>
                  <ul class="list-disc pl-5">
                    <li
                      v-for="(warning, index) in selectedWarnings"
                      :key="`${warning.code}:${index}`"
                    >
                      {{ warningLabel(warning.code) }}：{{ warning.message }}
                    </li>
                  </ul>
                </div>
              </div>
              <div v-if="wizard.selectedItemIssues.length" class="alert alert-warning alert-soft text-xs">
                <div>
                  <div class="font-medium">帧结构表单有无法解析的字段，请展开“微调帧结构”修正：</div>
                  <ul class="list-disc pl-5">
                    <li v-for="(issue, index) in wizard.selectedItemIssues" :key="index">
                      {{ issue }}
                    </li>
                  </ul>
                </div>
              </div>
            </div>

            <details :key="wizard.selectedIndex" class="rounded border border-base-300 p-2">
              <summary class="cursor-pointer text-sm font-medium">微调帧结构</summary>
              <div class="mt-3">
                <FrameStructureEditor :form="activeItem.frameForm" />
              </div>
            </details>
          </div>
        </section>

        <section class="card min-w-0 bg-base-100 shadow-sm">
          <div class="card-body gap-3">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <h2 class="card-title text-base">草稿预览</h2>
              <div class="flex flex-wrap items-center gap-2">
                <label class="flex items-center gap-1 text-xs whitespace-nowrap">
                  底色
                  <select v-model="wizard.background" class="select select-xs">
                    <option v-for="item in PREVIEW_BACKGROUNDS" :key="item" :value="item">
                      {{ label(BACKGROUND_LABELS, item) }}
                    </option>
                  </select>
                </label>
                <label class="flex items-center gap-1 text-xs whitespace-nowrap">
                  列数
                  <input v-model="wizard.columnsText" class="input input-xs w-16" inputmode="numeric" />
                </label>
                <button
                  type="button"
                  class="btn btn-outline btn-xs"
                  :disabled="wizard.hasLocalIssues || wizard.planLoading || wizard.detectingCount > 0"
                  @click="wizard.runPlan()"
                >
                  <span v-if="wizard.planLoading" class="loading loading-spinner loading-xs"></span>
                  刷新预演
                </button>
              </div>
            </div>

            <div v-if="wizard.planResult" class="flex flex-wrap items-center gap-2 text-xs">
              <span>草稿 <span class="font-mono">{{ shortId(wizard.planResult.draft_id) }}</span></span>
              <span class="text-base-content/60">过期 {{ formatTime(wizard.planResult.expires_at) }}</span>
              <Badge
                :text="`成功 ${wizard.planResult.success_count} / 失败 ${wizard.planResult.failure_count}`"
                :tone="
                  wizard.planResult.status === 'succeeded'
                    ? 'success'
                    : wizard.planResult.status === 'partial'
                      ? 'warning'
                      : 'error'
                "
              />
              <span v-if="wizard.planStale" class="badge badge-warning badge-xs">
                已修改，正在重新预演
              </span>
            </div>

            <ErrorNotice v-if="wizard.planError" :error="wizard.planError" title="预演失败" />
            <button
              v-if="wizard.planNeedsRestart"
              type="button"
              class="btn btn-primary btn-sm self-start"
              @click="wizard.resetWizard()"
            >
              重新选择文件
            </button>

            <div
              v-if="wizard.planLoading"
              class="flex items-center gap-2 text-sm text-base-content/70"
            >
              <span class="loading loading-spinner loading-xs"></span>
              正在生成草稿预览…
            </div>
            <div
              v-else-if="wizard.detectingCount > 0 && !selectedDraft"
              class="flex items-center gap-2 text-sm text-base-content/70"
            >
              <span class="loading loading-spinner loading-xs"></span>
              正在识别帧结构，随后生成草稿预览…
            </div>

            <ErrorNotice
              v-if="selectedPlanError"
              :error="selectedPlanError"
              title="条目校验失败"
            />
            <div
              v-else-if="selectedPlanFailed"
              class="alert alert-error alert-soft text-xs"
            >
              <div>当前条目未通过预演，请检查帧结构与文件。</div>
            </div>

            <template v-if="selectedDraft">
              <ImportDraftPreview
                :key="`${wizard.planResult?.draft_id ?? 'draft'}:${wizard.selectedIndex}`"
                :draft="selectedDraft"
              />
            </template>
          </div>
        </section>
      </div>
    </div>

    <div
      class="flex flex-wrap items-center justify-between gap-2 rounded-box border border-base-300 bg-base-100 px-4 py-3 shadow-sm"
    >
      <span class="text-xs text-base-content/60">
        {{ nextHint || "确认帧结构与预览后，进入补充信息。" }}
      </span>
      <button
        type="button"
        class="btn btn-primary btn-sm"
        :disabled="!wizard.canGoToMetadata"
        @click="wizard.goToMetadata()"
      >
        <span v-if="wizard.planLoading" class="loading loading-spinner loading-xs"></span>
        下一步：补充信息
      </button>
    </div>
  </div>
</template>
