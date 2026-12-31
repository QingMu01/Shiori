<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { formatBytes, formatTime } from "../../core/format.ts";
import {
  BACKGROUND_LABELS,
  DETECT_SOURCE_LABELS,
  FRAME_MODE_LABELS,
  label,
  warningLabel,
} from "../../core/labels.ts";
import type { ApiError, CoreWarning } from "../../core/types/index.ts";
import FrameStructureEditor from "./FrameStructureEditor.vue";
import ImportDraftPreview from "./ImportDraftPreview.vue";
import {
  itemUsesFrameStructure,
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
const usesFrame = computed(() => itemUsesFrameStructure(activeItem.value));
const selectedDraft = computed(() => wizard.selectedDraft);

const adjustTab = ref<"auto" | "manual">("auto");
const listRef = ref<HTMLElement | null>(null);

function activeCandidate(item: ImportWizardItem) {
  return (
    item.candidates.find((candidate) => candidate.candidate_id === item.selectedCandidateId) ?? null
  );
}

const selectedCandidate = computed(() => activeCandidate(activeItem.value));
const activeSourceSize = computed<{ width: number; height: number } | null>(() => {
  const item = activeItem.value;
  if (item.sourceWidth && item.sourceHeight) {
    return { width: item.sourceWidth, height: item.sourceHeight };
  }
  return null;
});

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
  if (wizard.planStale) return "内容已修改，正在自动更新草稿预览…";
  if (!wizard.planResult) return "即将生成草稿预览…";
  return "";
});

const selectedStatus = computed<{ text: string; tone: "success" | "warning" | "error" | "ghost" }>(() => {
  const item = activeItem.value;
  if (item.detecting) return { text: "识别中", tone: "ghost" };
  if (item.detectError) return { text: "识别失败", tone: "warning" };
  if (selectedPlanError.value || selectedPlanFailed.value) {
    return { text: "预演未通过", tone: "error" };
  }
  if (wizard.planStale || wizard.planLoading) return { text: "更新中", tone: "warning" };
  if (!wizard.planResult) return { text: "等待自动预演", tone: "ghost" };
  return { text: "自动预演已就绪", tone: "success" };
});

watch(
  () => wizard.selectedIndex,
  () => {
    adjustTab.value = "auto";
    void nextTick(() => {
      const current = listRef.value?.querySelector<HTMLElement>(
        `[data-item-index="${wizard.selectedIndex}"]`,
      );
      current?.scrollIntoView?.({ block: "nearest" });
    });
  },
);

function selectRelative(delta: number): void {
  const next = wizard.selectedIndex + delta;
  if (next >= 0 && next < wizard.items.length) wizard.selectItem(next);
}

function itemModeSummary(item: ImportWizardItem): string {
  if (!itemUsesFrameStructure(item)) return "由格式解析器处理";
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
  <div class="flex min-h-0 flex-1 flex-col gap-3">
    <div
      v-if="wizard.detectingCount > 0 || wizard.uploadExpiresAt || wizard.batchCount > 1"
      class="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 text-xs"
    >
      <span v-if="wizard.detectingCount > 0" class="flex items-center gap-2">
        <span class="loading loading-spinner loading-xs"></span>
        正在识别帧结构（{{ wizard.items.length - wizard.detectingCount }} / {{ wizard.items.length }}）…
        <progress
          class="progress progress-primary h-1 w-24"
          :value="wizard.items.length - wizard.detectingCount"
          :max="wizard.items.length"
        ></progress>
      </span>
      <span v-if="wizard.uploadExpiresAt" class="text-base-content/60">
        上传会话有效期至 {{ formatTime(wizard.uploadExpiresAt) }}
      </span>
      <span v-if="wizard.batchCount > 1" class="text-base-content/60">
        共 {{ wizard.items.length }} 个文件 · 自动分 {{ wizard.batchCount }} 批
      </span>
    </div>

    <div
      class="grid min-h-0 flex-1 gap-3 overflow-auto lg:grid-cols-[minmax(10.5rem,13rem)_minmax(0,1fr)] lg:grid-rows-[minmax(0,1fr)] lg:overflow-hidden"
    >
      <section class="card min-h-0 min-w-0 bg-base-100 shadow-sm">
        <div class="card-body min-h-0 gap-2 p-2.5">
          <div class="flex shrink-0 items-center justify-between gap-2 px-1">
            <h2 class="text-sm font-medium">待导入文件</h2>
            <span class="text-xs text-base-content/60">
              {{ wizard.items.length }} 个
              <template v-if="wizard.batchCount > 1"> · {{ wizard.batchCount }} 批</template>
            </span>
          </div>
          <ul ref="listRef" class="flex min-h-0 flex-1 flex-col gap-1 overflow-auto pr-1">
            <li
              v-for="(item, index) in wizard.items"
              :key="`${item.uploadFile.path}:${index}`"
              class="flex min-w-0 items-stretch gap-1"
            >
              <button
                type="button"
                :data-item-index="index"
                class="flex min-w-0 flex-1 flex-col gap-1 rounded border p-1.5 text-left transition-colors"
                :class="
                  index === wizard.selectedIndex
                    ? 'border-primary bg-primary/5'
                    : 'border-base-300 hover:bg-base-200/50'
                "
                @click="wizard.selectItem(index)"
              >
                <div class="flex min-w-0 items-center gap-1.5">
                  <span v-if="item.detecting" class="loading loading-spinner loading-xs shrink-0"></span>
                  <span
                    v-else
                    class="badge badge-xs shrink-0"
                    :class="item.detectError || planFailed(index) ? 'badge-error' : 'badge-ghost'"
                  >
                    {{ item.detectError ? "识别失败" : planFailed(index) ? "需检查" : "就绪" }}
                  </span>
                  <span
                    class="min-w-0 flex-1 truncate text-xs font-medium"
                    :title="uploadDisplayName(item.uploadFile)"
                  >
                    {{ uploadDisplayName(item.uploadFile) }}
                  </span>
                  <span class="shrink-0 text-[10px] text-base-content/50">
                    {{ formatBytes(item.uploadFile.size_bytes) }}
                  </span>
                </div>
                <div class="flex items-center gap-2">
                  <span class="min-w-0 flex-1 truncate text-[11px] text-base-content/70">
                    {{ itemModeSummary(item) }}
                  </span>
                  <span v-if="item.extraFiles.length > 0" class="shrink-0 text-[10px] text-base-content/50">
                    +{{ item.extraFiles.length }} 文件
                  </span>
                  <span
                    v-if="itemWarningCount(item, index) > 0"
                    class="shrink-0 text-[10px] text-warning"
                  >
                    {{ itemWarningCount(item, index) }} 提示
                  </span>
                </div>
              </button>
              <button
                type="button"
                class="btn btn-ghost btn-xs h-auto min-h-0 shrink-0 px-1.5 text-error"
                :disabled="wizard.committing || wizard.uploading || wizard.jobLoading"
                title="从本次导入中移除此条目"
                @click="wizard.removeItem(index)"
              >
                移除
              </button>
            </li>
          </ul>
        </div>
      </section>

      <div v-if="selectedItem" class="flex min-h-0 min-w-0 flex-col gap-2.5">
        <section class="card min-w-0 shrink-0 bg-base-100 shadow-sm">
          <div class="flex flex-wrap items-center gap-2 px-3 py-2">
            <button
              type="button"
              class="btn btn-ghost btn-xs shrink-0"
              :disabled="wizard.selectedIndex <= 0"
              @click="selectRelative(-1)"
            >
              上一条
            </button>
            <div class="min-w-0 flex-1">
              <div class="flex min-w-0 items-center gap-2">
                <span class="badge badge-primary badge-sm shrink-0 tabular-nums">
                  {{ wizard.selectedIndex + 1 }} / {{ wizard.items.length }}
                </span>
                <h2
                  class="min-w-0 truncate text-sm font-semibold"
                  :title="uploadDisplayName(activeItem.uploadFile)"
                >
                  {{ uploadDisplayName(activeItem.uploadFile) }}
                </h2>
                <span v-if="wizard.batchCount > 1" class="badge badge-ghost badge-xs shrink-0">
                  第 {{ activeItem.batchIndex + 1 }} 批
                </span>
                <Badge :text="selectedStatus.text" :tone="selectedStatus.tone" />
              </div>
              <div
                class="truncate font-mono text-[11px] text-base-content/50"
                :title="activeItem.uploadFile.path"
              >
                {{ activeItem.uploadFile.path }}
              </div>
            </div>
            <button
              type="button"
              class="btn btn-ghost btn-xs shrink-0"
              :disabled="wizard.selectedIndex >= wizard.items.length - 1"
              @click="selectRelative(1)"
            >
              下一条
            </button>
            <button
              type="button"
              class="btn btn-outline btn-error btn-xs shrink-0"
              :disabled="wizard.committing || wizard.uploading || wizard.jobLoading"
              title="从本次导入中移除此条目"
              @click="wizard.removeItem(wizard.selectedIndex)"
            >
              移除此条目
            </button>
          </div>
        </section>

        <div
          class="grid min-h-0 flex-1 gap-3 overflow-auto lg:grid-cols-[minmax(0,1fr)_minmax(16rem,20rem)] lg:grid-rows-[minmax(0,1fr)] lg:overflow-hidden"
        >
          <section class="card flex min-h-0 min-w-0 flex-col bg-base-100 shadow-sm">
            <div class="card-body min-h-0 flex flex-1 flex-col gap-2 p-2.5">
              <div class="flex shrink-0 flex-wrap items-center gap-2">
                <h2 class="text-sm font-semibold">自动预演</h2>
                <Badge
                  v-if="wizard.planResult"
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
                  {{ wizard.planLoading ? "正在更新预演…" : "已修改，即将自动更新" }}
                </span>
                <div class="ml-auto flex flex-wrap items-center gap-1.5">
                  <label class="flex items-center gap-1 text-[11px] whitespace-nowrap">
                    底色
                    <select v-model="wizard.background" class="select select-xs h-6 min-h-0">
                      <option v-for="item in PREVIEW_BACKGROUNDS" :key="item" :value="item">
                        {{ label(BACKGROUND_LABELS, item) }}
                      </option>
                    </select>
                  </label>
                  <label class="flex items-center gap-1 text-[11px] whitespace-nowrap">
                    列数
                    <input
                      v-model="wizard.columnsText"
                      class="input input-xs h-6 w-14"
                      inputmode="numeric"
                    />
                  </label>
                  <button
                    type="button"
                    class="btn btn-outline btn-xs h-6 min-h-0 px-2"
                    :disabled="
                      wizard.selectedItemIssues.length > 0 ||
                      wizard.planLoading ||
                      activeItem.detecting
                    "
                    @click="wizard.runPlan()"
                  >
                    <span v-if="wizard.planLoading" class="loading loading-spinner loading-xs"></span>
                    立即刷新预演
                  </button>
                </div>
              </div>

              <div
                v-if="wizard.planResult"
                class="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-base-content/60"
              >
                <span>草稿 <span class="font-mono">{{ wizard.planDraftLabel }}</span></span>
                <span>过期 {{ formatTime(wizard.planResult.expires_at) }}</span>
              </div>

              <ErrorNotice v-if="wizard.planError" :error="wizard.planError" title="预演失败" compact />
              <button
                v-if="wizard.planNeedsRestart"
                type="button"
                class="btn btn-primary btn-xs shrink-0 self-start"
                @click="wizard.resetWizard()"
              >
                重新选择文件
              </button>
              <div
                v-if="wizard.planResult && wizard.planResult.failure_count > 0"
                class="alert alert-warning alert-soft shrink-0 text-[11px]"
              >
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <span>
                    {{ wizard.planResult.failure_count }} 个条目未通过预演；可移除失败条目后继续导入其余素材。
                  </span>
                  <button
                    type="button"
                    class="btn btn-outline btn-xs h-6 min-h-0 px-2"
                    @click="wizard.removeFailedItems()"
                  >
                    移除失败条目
                  </button>
                </div>
              </div>

              <div
                v-if="wizard.planLoading"
                class="flex shrink-0 items-center gap-2 text-xs text-base-content/70"
              >
                <span class="loading loading-spinner loading-xs"></span>
                正在生成草稿预览…
              </div>
              <div
                v-else-if="wizard.detectingCount > 0 && !selectedDraft"
                class="flex shrink-0 items-center gap-2 text-xs text-base-content/70"
              >
                <span class="loading loading-spinner loading-xs"></span>
                正在识别帧结构，随后生成草稿预览…
              </div>

              <div class="min-h-0 flex-1 overflow-auto pr-1">
                <ErrorNotice
                  v-if="selectedPlanError"
                  :error="selectedPlanError"
                  title="条目校验失败"
                  compact
                />
                <div
                  v-else-if="selectedPlanFailed"
                  class="alert alert-error alert-soft text-xs"
                >
                  <div>当前条目未通过预演，请检查帧结构与文件。</div>
                </div>
                <template v-if="selectedDraft">
                  <ImportDraftPreview
                    :key="`${wizard.planDraftLabel}:${wizard.selectedIndex}`"
                    :draft="selectedDraft"
                  />
                </template>
                <div
                  v-else-if="!wizard.planLoading && !wizard.detectingCount && !selectedPlanError && !selectedPlanFailed"
                  class="text-xs text-base-content/50"
                >
                  当前条目还没有可展示的草稿预览。
                </div>
              </div>
            </div>
          </section>

          <section class="card flex min-h-0 min-w-0 flex-col bg-base-100 shadow-sm">
            <div class="card-body min-h-0 flex flex-1 flex flex-col gap-2 p-2.5">
              <div
                v-if="!usesFrame"
                class="alert alert-info alert-soft shrink-0 text-xs"
              >
                <div>
                  该条目不是帧图像，由 Core 格式解析器直接处理（视频/音频/模型/图集/文档或不透明文件），无需选择帧结构。可在下一步补充标题与标签后导入。
                </div>
              </div>
              <template v-else>
              <div class="flex shrink-0 items-center gap-1 rounded-box bg-base-200 p-1" role="tablist">
                <button
                  type="button"
                  role="tab"
                  class="btn btn-xs h-6 min-h-0 flex-1"
                  :class="adjustTab === 'auto' ? 'btn-primary' : 'btn-ghost'"
                  :aria-selected="adjustTab === 'auto'"
                  @click="adjustTab = 'auto'"
                >
                  自动识别
                </button>
                <button
                  type="button"
                  role="tab"
                  class="btn btn-xs h-6 min-h-0 flex-1"
                  :class="adjustTab === 'manual' ? 'btn-primary' : 'btn-ghost'"
                  :aria-selected="adjustTab === 'manual'"
                  @click="adjustTab = 'manual'"
                >
                  手动微调
                </button>
              </div>

              <div class="flex min-h-0 flex-1 flex-col gap-2 overflow-auto pr-1">
                <template v-if="adjustTab === 'auto'">
                  <div class="flex items-center justify-between gap-2">
                    <span class="text-xs font-medium">识别方案</span>
                    <div class="flex items-center gap-1">
                      <button
                        v-if="activeItem.detectError"
                        type="button"
                        class="btn btn-outline btn-xs h-6 min-h-0 px-2"
                        @click="wizard.retryDetect(activeItem)"
                      >
                        重试识别
                      </button>
                      <button
                        v-if="activeItem.detectError || selectedPlanFailed || selectedPlanError"
                        type="button"
                        class="btn btn-outline btn-error btn-xs h-6 min-h-0 px-2"
                        @click="wizard.removeItem(wizard.selectedIndex)"
                      >
                        移除此条目
                      </button>
                      <span
                        v-if="!activeItem.detectError && !selectedPlanFailed && !selectedPlanError"
                        class="text-[11px] text-base-content/50"
                      >
                        点击方案即更新左侧预演
                      </span>
                    </div>
                  </div>

                  <div v-if="activeItem.detecting" class="flex items-center gap-2 text-xs text-base-content/70">
                    <span class="loading loading-spinner loading-xs"></span>
                    正在识别帧结构…
                  </div>

                  <template v-if="activeItem.detectError">
                    <ErrorNotice :error="activeItem.detectError" title="自动识别失败，已先使用单张图片" compact />
                  </template>

                  <div v-if="activeItem.candidates.length > 0" class="flex flex-col gap-1.5">
                    <button
                      v-for="candidate in activeItem.candidates"
                      :key="candidate.candidate_id"
                      type="button"
                      class="flex w-full flex-col gap-1 rounded border p-1.5 text-left transition-colors"
                      :class="
                        activeItem.selectedCandidateId === candidate.candidate_id
                          ? 'border-primary bg-primary/5'
                          : 'border-base-300 hover:border-primary/50'
                      "
                      @click="wizard.applyCandidate(activeItem, candidate)"
                    >
                      <span class="flex flex-wrap items-center gap-1.5 text-xs">
                        <span class="font-medium">{{ candidate.label }}</span>
                        <Badge :text="label(DETECT_SOURCE_LABELS, candidate.source_kind)" tone="ghost" />
                        <span class="text-[11px] text-base-content/60 tabular-nums">
                          {{ Math.round(candidate.confidence * 100) }}%
                        </span>
                        <span
                          v-if="activeItem.selectedCandidateId === candidate.candidate_id"
                          class="badge badge-primary badge-xs ml-auto"
                        >
                          采用
                        </span>
                      </span>
                      <span class="text-[11px] text-base-content/70">
                        {{ summarizeFrameStructure(candidate.frame_structure_summary) }}
                      </span>
                      <span
                        v-for="(warning, index) in candidate.warnings"
                        :key="`${warning.code}:${index}`"
                        class="text-[11px] text-warning"
                      >
                        {{ warningLabel(warning.code) }}：{{ warning.message }}
                      </span>
                    </button>
                  </div>

                  <button
                    type="button"
                    class="flex w-full items-center gap-2 rounded border p-1.5 text-left transition-colors"
                    :class="
                      activeItem.selectedCandidateId === '' && activeItem.frameForm.mode === 'single'
                        ? 'border-primary bg-primary/5'
                        : 'border-base-300 hover:border-primary/50'
                    "
                    @click="wizard.useSingle(activeItem)"
                  >
                    <span class="text-xs font-medium">使用单张图片</span>
                    <span class="min-w-0 flex-1 truncate text-[11px] text-base-content/60">
                      整个文件作为一张静态图
                    </span>
                    <span
                      v-if="activeItem.selectedCandidateId === '' && activeItem.frameForm.mode === 'single'"
                      class="badge badge-primary badge-xs shrink-0"
                    >
                      采用
                    </span>
                  </button>

                  <div class="rounded border border-base-300 p-2 text-[11px]">
                    <div class="flex flex-wrap items-center gap-1.5">
                      <span class="font-medium">帧结构摘要</span>
                      <span class="text-base-content/70">{{ structureSummaryText }}</span>
                    </div>
                  </div>

                  <div v-if="selectedWarnings.length" class="alert alert-warning alert-soft text-[11px]">
                    <div>
                      <div class="font-medium">提示</div>
                      <ul class="list-disc pl-4">
                        <li
                          v-for="(warning, index) in selectedWarnings"
                          :key="`${warning.code}:${index}`"
                        >
                          {{ warningLabel(warning.code) }}：{{ warning.message }}
                        </li>
                      </ul>
                    </div>
                  </div>
                  <div
                    v-if="wizard.selectedItemIssues.length"
                    class="alert alert-warning alert-soft text-[11px]"
                  >
                    <div>
                      <div class="font-medium">帧结构表单有无法解析的字段，请切到“手动微调”修正：</div>
                      <ul class="list-disc pl-4">
                        <li v-for="(issue, index) in wizard.selectedItemIssues" :key="index">
                          {{ issue }}
                        </li>
                      </ul>
                    </div>
                  </div>
                </template>

                <template v-else>
                  <div class="text-[11px] text-base-content/60">
                    预演按条目独立执行；修改行列数或帧参数后会自动更新左侧草稿，无需手动刷新。也可以点击上方“立即刷新预演”；点击“自动识别”方案可快速恢复。
                  </div>
                  <div v-if="wizard.selectedItemIssues.length" class="alert alert-warning alert-soft text-[11px]">
                    <div>
                      <div class="font-medium">字段尚未完成：</div>
                      <ul class="list-disc pl-4">
                        <li v-for="(issue, index) in wizard.selectedItemIssues" :key="index">
                          {{ issue }}
                        </li>
                      </ul>
                    </div>
                  </div>
                  <FrameStructureEditor
                    :key="`${wizard.selectedIndex}:${activeItem.selectedCandidateId}`"
                    :form="activeItem.frameForm"
                    :source-size="activeSourceSize"
                  />
                </template>
              </div>
              </template>
            </div>
          </section>
        </div>
      </div>
    </div>

    <div
      class="flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-box border border-base-300 bg-base-100 px-4 py-2 shadow-sm"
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
