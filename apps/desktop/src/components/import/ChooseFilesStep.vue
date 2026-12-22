<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref } from "vue";

import ErrorNotice from "../ErrorNotice.vue";
import { isDesktopAvailable, pickDirectory, pickFiles } from "../../core/desktop.ts";
import { formatBytes } from "../../core/format.ts";
import {
  importSelectionIssues,
  isSupportedImagePath,
  summarizeImportSelection,
  type ImportSelectionSummary,
} from "../../core/importSources.ts";
import { normalizeError } from "../../core/transport.ts";
import type { ApiError } from "../../core/types.ts";
import { uploadStageLabel } from "./importWizard.ts";
import type { ImportWizard } from "./useImportWizard.ts";

const { wizard } = defineProps<{ wizard: ImportWizard }>();

interface SelectedEntry {
  path: string;
  kind: "file" | "folder";
}

const desktopAvailable = isDesktopAvailable();
const entries = ref<SelectedEntry[]>([]);
const duplicateMessage = ref("");
const pickerError = ref<ApiError | null>(null);
const dropActive = ref(false);
const picking = ref(false);
const viewActive = ref(true);
let unlistenDragDrop: (() => void) | null = null;
let listenerGeneration = 0;

function addPaths(rawPaths: readonly string[], mode: "file" | "folder" | "auto"): void {
  if (wizard.uploading) return;
  const existing = new Set(entries.value.map((entry) => entry.path));
  const next = [...entries.value];
  let duplicates = 0;
  for (const raw of rawPaths) {
    const path = raw.trim();
    if (!path) continue;
    if (existing.has(path)) {
      duplicates += 1;
      continue;
    }
    let kind: SelectedEntry["kind"];
    if (mode === "folder") kind = "folder";
    else if (mode === "file") kind = "file";
    else kind = isSupportedImagePath(path) ? "file" : "folder";
    next.push({ path, kind });
    existing.add(path);
  }
  entries.value = next;
  duplicateMessage.value = duplicates > 0 ? `已忽略 ${duplicates} 个重复选择的路径。` : "";
}

const summary = computed<ImportSelectionSummary>(() => {
  const filePaths = entries.value
    .filter((entry) => entry.kind === "file")
    .map((entry) => entry.path);
  const fileSummary = summarizeImportSelection(filePaths);
  const folders = entries.value
    .filter((entry) => entry.kind === "folder")
    .map((entry) => entry.path);
  return {
    total: entries.value.length,
    valid: [...fileSummary.valid, ...folders],
    unsupported: fileSummary.unsupported,
    duplicates: fileSummary.duplicates,
  };
});

const uploadPaths = computed(() =>
  entries.value
    .filter((entry) => entry.kind === "folder" || isSupportedImagePath(entry.path))
    .map((entry) => entry.path),
);

const issues = computed(() => importSelectionIssues(summary.value));

const canUpload = computed(
  () =>
    desktopAvailable &&
    !wizard.uploading &&
    !picking.value &&
    uploadPaths.value.length > 0 &&
    summary.value.unsupported.length === 0,
);

async function chooseImages(): Promise<void> {
  if (!desktopAvailable || picking.value || wizard.uploading) return;
  pickerError.value = null;
  picking.value = true;
  try {
    const paths = await pickFiles({ title: "选择 PNG 图片", extensions: ["png"] });
    if (paths.length > 0) addPaths(paths, "file");
  } catch (caught) {
    pickerError.value = normalizeError(caught);
  } finally {
    picking.value = false;
  }
}

async function chooseFolder(): Promise<void> {
  if (!desktopAvailable || picking.value || wizard.uploading) return;
  pickerError.value = null;
  picking.value = true;
  try {
    const path = await pickDirectory({ title: "选择包含 PNG 图片的文件夹" });
    if (path) addPaths([path], "folder");
  } catch (caught) {
    pickerError.value = normalizeError(caught);
  } finally {
    picking.value = false;
  }
}

function removeEntry(index: number): void {
  entries.value.splice(index, 1);
  duplicateMessage.value = "";
}

function clearEntries(): void {
  entries.value = [];
  duplicateMessage.value = "";
  pickerError.value = null;
  if (wizard.uploadError) wizard.resetWizard({ cancelUpload: false });
}

const uploadPercent = computed<number | null>(() => {
  const progress = wizard.uploadProgress;
  if (!progress || progress.totalBytes <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((progress.doneBytes / progress.totalBytes) * 100)));
});

const uploadProgressText = computed(() => {
  const progress = wizard.uploadProgress;
  if (!progress) return wizard.uploading ? "正在准备上传…" : "";
  const parts: string[] = [uploadStageLabel(progress.stage)];
  if (progress.totalBytes > 0) {
    parts.push(`${formatBytes(progress.doneBytes)} / ${formatBytes(progress.totalBytes)}`);
  } else if (progress.doneBytes > 0) {
    parts.push(formatBytes(progress.doneBytes));
  }
  if (uploadPercent.value !== null) parts.push(`${uploadPercent.value}%`);
  return parts.join(" · ");
});

async function registerDragDrop(): Promise<void> {
  if (!desktopAvailable) return;
  const generation = ++listenerGeneration;
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    const off = await getCurrentWebview().onDragDropEvent((event) => {
      if (generation !== listenerGeneration) return;
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        if (viewActive.value && !wizard.uploading) dropActive.value = true;
        return;
      }
      if (payload.type === "drop") {
        dropActive.value = false;
        if (!viewActive.value || wizard.uploading) return;
        if (payload.paths.length > 0) addPaths(payload.paths, "auto");
        return;
      }
      dropActive.value = false;
    });
    if (generation !== listenerGeneration) {
      off();
      return;
    }
    unlistenDragDrop = off;
  } catch {
    // Native drag-drop is optional; the picker buttons remain available.
  }
}

function unregisterDragDrop(): void {
  listenerGeneration += 1;
  if (unlistenDragDrop) {
    unlistenDragDrop();
    unlistenDragDrop = null;
  }
}

onMounted(() => {
  void registerDragDrop();
});

onBeforeUnmount(() => {
  unregisterDragDrop();
});

onActivated(() => {
  viewActive.value = true;
});

onDeactivated(() => {
  viewActive.value = false;
  dropActive.value = false;
});
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">选择文件</h2>
        <div v-if="!desktopAvailable" class="alert alert-info alert-soft text-sm">
          <div>
            当前是浏览器联调模式，不能读取本机文件。请在桌面应用中使用导入向导：拖拽 PNG
            文件或文件夹，或点击下方选择按钮。
          </div>
        </div>
        <div
          class="flex flex-col items-center justify-center gap-2 rounded-box border-2 border-dashed px-4 py-8 text-center transition-colors"
          :class="[
            dropActive ? 'border-primary bg-primary/5' : 'border-base-300 bg-base-200/40',
            desktopAvailable ? '' : 'opacity-60',
          ]"
        >
          <div class="text-sm font-medium">
            {{ dropActive ? "松开即可添加文件和文件夹" : "拖拽 PNG 文件或文件夹到这里，或使用下方按钮" }}
          </div>
          <div class="text-xs text-base-content/60">
            仅支持 PNG 图片；选择文件夹时会自动展开其中的 PNG。
          </div>
          <div class="mt-2 flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="!desktopAvailable || picking || wizard.uploading"
              @click="chooseImages"
            >
              <span v-if="picking" class="loading loading-spinner loading-xs"></span>
              选择图片…
            </button>
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="!desktopAvailable || picking || wizard.uploading"
              @click="chooseFolder"
            >
              选择文件夹…
            </button>
          </div>
        </div>
        <ErrorNotice v-if="pickerError" :error="pickerError" title="选择文件失败" />
        <div v-if="!desktopAvailable" class="text-xs text-base-content/60">
          浏览器模式下不会模拟上传，待导入列表保持为空。
        </div>
      </div>
    </section>

    <section v-if="entries.length > 0" class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h2 class="card-title text-base">
            待导入列表
            <span class="text-xs font-normal text-base-content/60">{{ entries.length }} 项</span>
          </h2>
          <button
            type="button"
            class="btn btn-ghost btn-xs"
            :disabled="wizard.uploading"
            @click="clearEntries"
          >
            清空
          </button>
        </div>
        <div v-if="duplicateMessage" class="alert alert-info alert-soft text-xs">
          <div>{{ duplicateMessage }}</div>
        </div>
        <div v-if="issues.length" class="alert alert-warning alert-soft text-xs">
          <ul class="list-disc pl-4">
            <li v-for="(issue, index) in issues" :key="index">{{ issue }}</li>
          </ul>
        </div>
        <ul class="flex max-h-80 flex-col gap-1 overflow-auto">
          <li
            v-for="(entry, index) in entries"
            :key="entry.path"
            class="flex min-w-0 items-center gap-2 rounded border border-base-300 px-2 py-1.5 text-xs"
          >
            <span class="badge badge-ghost badge-xs shrink-0">
              {{ entry.kind === "folder" ? "文件夹" : "图片" }}
            </span>
            <span class="min-w-0 flex-1 truncate font-mono" :title="entry.path">{{ entry.path }}</span>
            <span v-if="entry.kind === 'folder'" class="hidden shrink-0 text-base-content/60 sm:inline">
              递归查找 PNG
            </span>
            <button
              type="button"
              class="btn btn-ghost btn-xs shrink-0 text-error"
              :disabled="wizard.uploading"
              @click="removeEntry(index)"
            >
              移除
            </button>
          </li>
        </ul>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div v-if="wizard.uploadError" class="flex flex-col gap-1">
          <ErrorNotice :error="wizard.uploadError" title="上传文件失败" />
          <p v-if="wizard.uploadError.message" class="text-xs text-base-content/60">
            {{ wizard.uploadError.message }}
          </p>
        </div>
        <div v-if="wizard.uploading" class="flex flex-col gap-2 rounded border border-base-300 p-3">
          <div class="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div class="flex flex-wrap items-center gap-2">
              <span class="loading loading-spinner loading-xs"></span>
              <span>{{ uploadProgressText }}</span>
            </div>
            <button
              type="button"
              class="btn btn-ghost btn-xs"
              @click="wizard.resetWizard({ cancelUpload: true })"
            >
              取消上传
            </button>
          </div>
          <progress
            class="progress progress-primary h-1.5 w-full"
            :value="uploadPercent ?? undefined"
            max="100"
          ></progress>
          <div class="text-xs text-base-content/60">
            正在把文件写入应用内的受控上传会话，请保持窗口打开。
          </div>
        </div>
        <div class="flex flex-wrap items-center justify-between gap-2">
          <span class="text-xs text-base-content/60">
            {{ desktopAvailable ? `可上传 ${uploadPaths.length} 项` : "请在桌面应用中导入" }}
          </span>
          <button
            type="button"
            class="btn btn-primary btn-sm"
            :disabled="!canUpload"
            @click="wizard.uploadSelection(uploadPaths)"
          >
            <span v-if="wizard.uploading" class="loading loading-spinner loading-xs"></span>
            {{ wizard.uploading ? "上传并识别中…" : "下一步：上传并识别" }}
          </button>
        </div>
      </div>
    </section>
  </div>
</template>
