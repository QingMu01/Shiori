<script setup lang="ts">
import { computed, ref } from "vue";

import ErrorNotice from "../ui/ErrorNotice.vue";
import { formatBytes, formatTime } from "../../core/format.ts";
import { ASSET_CLASS_LABELS, FRAME_MODE_LABELS, label } from "../../core/labels.ts";
import { splitTags } from "../../core/assets/metadata.ts";
import type { ApiError } from "../../core/types/index.ts";
import { notify } from "../../stores/notice.ts";
import {
  itemUsesFrameStructure,
  summarizeFrameStructure,
  uploadDisplayName,
  type ImportWizardItem,
} from "./importWizard.ts";
import type { ImportWizard } from "./useImportWizard.ts";

const { wizard } = defineProps<{ wizard: ImportWizard }>();

const batchTags = ref("");

interface FailedItem {
  index: number;
  title: string;
  error: ApiError | null;
}

const failedItems = computed<FailedItem[]>(() => {
  const result = wizard.planResult;
  if (!result) return [];
  const failures: FailedItem[] = [];
  for (const entry of result.items) {
    if (entry.ok) continue;
    const item = wizard.items[entry.index];
    failures.push({
      index: entry.index,
      title: item ? uploadDisplayName(item.uploadFile) : entry.source,
      error: entry.error ?? null,
    });
  }
  return failures;
});

function addTagsToAll(): void {
  if (wizard.committing) return;
  const additions = splitTags(batchTags.value);
  if (additions.length === 0) return;
  for (const item of wizard.items) {
    const existing = splitTags(item.tagsText);
    for (const tag of additions) {
      if (!existing.includes(tag)) existing.push(tag);
    }
    item.tagsText = existing.join(", ");
  }
  batchTags.value = "";
  notify({ kind: "success", title: `已为全部 ${wizard.items.length} 个素材添加标签` });
}

function issuesFor(index: number): string[] {
  return wizard.itemIssues[index] ?? [];
}

function structureText(item: ImportWizardItem, index: number): string {
  if (!itemUsesFrameStructure(item)) {
    const entry = wizard.planItemFor(index);
    return entry?.draft
      ? label(ASSET_CLASS_LABELS, entry.draft.asset_class) || entry.draft.asset_class
      : "由格式解析器处理";
  }
  const entry = wizard.planItemFor(index);
  if (entry?.draft) return summarizeFrameStructure(entry.draft.frame_structure_summary);
  const candidate = item.candidates.find(
    (entry) => entry.candidate_id === item.selectedCandidateId,
  );
  if (candidate) return summarizeFrameStructure(candidate.frame_structure_summary);
  return label(FRAME_MODE_LABELS, item.frameForm.mode);
}
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <h2 class="text-base font-semibold">补充信息（可选）</h2>
        <p class="text-xs text-base-content/60">
          标题默认使用文件名；可以只修改部分条目，或直接点击“确认并导入”。导入位置使用各上传会话的默认位置。
        </p>
        <div class="text-xs text-base-content/60">
          <template v-if="wizard.uploadExpiresAt">
            上传会话有效期至 {{ formatTime(wizard.uploadExpiresAt) }}，请在过期前完成导入。
            <template v-if="wizard.batchCount > 1">（共 {{ wizard.batchCount }} 批自动上传）</template>
          </template>
          <template v-else>
            草稿有效期约 1 小时；如果提示上传会话或草稿已过期，请重新选择文件导入。
          </template>
        </div>
      </div>
    </section>

    <section v-if="wizard.items.length > 1" class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <div class="text-sm font-medium">为全部添加标签</div>
        <div class="flex flex-wrap items-center gap-2">
          <input
            v-model="batchTags"
            class="input input-sm min-w-0 flex-1"
            placeholder="例如：动作, 主角（逗号或换行分隔）"
            :disabled="wizard.committing"
            @keydown.enter.prevent="addTagsToAll"
          />
          <button
            type="button"
            class="btn btn-outline btn-sm shrink-0"
            :disabled="wizard.committing || !batchTags.trim()"
            @click="addTagsToAll"
          >
            添加到全部
          </button>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h2 class="card-title text-base">素材信息</h2>
          <span class="text-xs text-base-content/60">{{ wizard.items.length }} 个素材</span>
        </div>

        <div v-if="failedItems.length" class="alert alert-error alert-soft text-xs">
          <div>
            <div class="font-medium">以下条目未通过预演，请返回预览修正或重新导入：</div>
            <ul class="list-disc pl-5">
              <li v-for="failure in failedItems" :key="failure.index">
                {{ failure.index + 1 }}. {{ failure.title }}
                <span v-if="failure.error">：{{ failure.error.message }}</span>
              </li>
            </ul>
          </div>
        </div>

        <div class="flex max-h-[36rem] flex-col gap-3 overflow-auto pr-1">
          <article
            v-for="(item, index) in wizard.items"
            :key="`${item.uploadFile.path}:${index}`"
            class="flex flex-col gap-3 rounded-box border border-base-300 p-3"
          >
            <div class="flex flex-wrap items-center gap-2">
              <span class="badge badge-ghost badge-sm tabular-nums">{{ index + 1 }}</span>
              <span class="min-w-0 flex-1 truncate text-sm font-medium" :title="item.uploadFile.path">
                {{ uploadDisplayName(item.uploadFile) }}
              </span>
              <span class="text-xs text-base-content/60">
                {{ formatBytes(item.uploadFile.size_bytes) }} · {{ structureText(item, index) }}
              </span>
              <button
                type="button"
                class="btn btn-ghost btn-xs shrink-0 text-error"
                :disabled="wizard.committing || wizard.uploading || wizard.jobLoading"
                title="从本次导入中移除此条目"
                @click="wizard.removeItem(index)"
              >
                移除此条目
              </button>
            </div>

            <div v-if="issuesFor(index).length" class="alert alert-warning alert-soft text-xs">
              <div>帧结构待修正：{{ issuesFor(index).join("；") }}</div>
            </div>

            <div class="grid gap-3 sm:grid-cols-2">
              <label class="form-control sm:col-span-2">
                <span class="mb-1 text-xs text-base-content/60">标题</span>
                <input
                  v-model="item.title"
                  class="input input-sm w-full"
                  :disabled="wizard.committing"
                  placeholder="素材标题"
                />
              </label>
              <label class="form-control sm:col-span-2">
                <span class="mb-1 text-xs text-base-content/60">标签（逗号或换行分隔）</span>
                <textarea
                  v-model="item.tagsText"
                  rows="2"
                  class="textarea textarea-sm w-full"
                  :disabled="wizard.committing"
                  placeholder="例如：动作, 主角"
                ></textarea>
              </label>
            </div>

            <details class="rounded border border-base-300 p-2 text-xs">
              <summary class="cursor-pointer text-base-content/70">更多信息（可选）</summary>
              <div class="mt-3 grid gap-3 sm:grid-cols-2">
                <label class="form-control sm:col-span-2">
                  <span class="mb-1 text-xs text-base-content/60">摘要</span>
                  <input
                    v-model="item.summary"
                    class="input input-sm w-full"
                    :disabled="wizard.committing"
                  />
                </label>
                <label class="form-control sm:col-span-2">
                  <span class="mb-1 text-xs text-base-content/60">描述</span>
                  <textarea
                    v-model="item.description"
                    rows="3"
                    class="textarea textarea-sm w-full"
                    :disabled="wizard.committing"
                  ></textarea>
                </label>
                <label class="form-control">
                  <span class="mb-1 text-xs text-base-content/60">分类</span>
                  <input
                    v-model="item.category"
                    class="input input-sm w-full"
                    :disabled="wizard.committing"
                  />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-xs text-base-content/60">系列</span>
                  <input
                    v-model="item.series"
                    class="input input-sm w-full"
                    :disabled="wizard.committing"
                  />
                </label>
                <label class="form-control sm:col-span-2">
                  <span class="mb-1 text-xs text-base-content/60">备注</span>
                  <textarea
                    v-model="item.notes"
                    rows="2"
                    class="textarea textarea-sm w-full"
                    :disabled="wizard.committing"
                  ></textarea>
                </label>
              </div>
            </details>
          </article>
        </div>

        <div v-if="wizard.commitError" class="flex flex-col gap-2">
          <ErrorNotice :error="wizard.commitError" title="提交导入失败" />
          <button
            v-if="wizard.commitNeedsRestart"
            type="button"
            class="btn btn-primary btn-sm self-start"
            @click="wizard.resetWizard()"
          >
            重新选择文件
          </button>
        </div>
      </div>
    </section>

    <div
      class="flex flex-wrap items-center justify-between gap-2 rounded-box border border-base-300 bg-base-100 px-4 py-3 shadow-sm"
    >
      <button
        type="button"
        class="btn btn-ghost btn-sm"
        :disabled="wizard.committing"
        @click="wizard.backToPreview()"
      >
        上一步：返回预览
      </button>
      <div class="flex flex-wrap items-center justify-end gap-2">
        <span v-if="wizard.hasLocalIssues" class="text-xs text-warning">
          有帧结构字段不完整，请返回预览修正。
        </span>
        <button
          type="button"
          class="btn btn-primary btn-sm"
          :disabled="wizard.committing || wizard.hasLocalIssues"
          @click="wizard.confirmImport()"
        >
          <span v-if="wizard.committing" class="loading loading-spinner loading-xs"></span>
          {{ wizard.committing ? "正在导入…" : "确认并导入" }}
        </button>
      </div>
    </div>
  </div>
</template>
