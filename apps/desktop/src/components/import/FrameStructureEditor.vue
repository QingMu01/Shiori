<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";

import JsonDetails from "../ui/JsonDetails.vue";
import {
  autoGridCell,
  buildFrameStructure,
  emptyFrameForm,
  emptySequenceForm,
  formatFramesJson,
  frameFormFromSpec,
  gridSlotKeys,
  parseFramesJson,
  splitKeyList,
  type FrameStructureForm,
  type SequenceForm,
} from "../../core/assets/frameStructure.ts";
import { FRAME_MODE_LABELS, GRID_ORDER_LABELS, label } from "../../core/labels.ts";
import { notify } from "../../stores/notice.ts";
import { FRAME_MODES, FRAME_SOURCE_ROLES } from "./importWizard.ts";

const { form, sourceSize } = defineProps<{
  form: FrameStructureForm;
  sourceSize?: { width: number; height: number } | null;
}>();

const built = computed(() => buildFrameStructure(form));
const formIssues = computed(() => built.value.issues);

let lastGridSlotFrames: string[] = [];

const gridAutoSummary = computed(() => {
  if (form.mode !== "grid" || !sourceSize) return null;
  const cell = autoGridCell(form.grid, sourceSize);
  const columns = gridCount(form.grid.columns);
  const rows = gridCount(form.grid.rows);
  if (!cell || columns <= 0 || rows <= 0) return null;
  const usedWidth = columns * cell.width;
  const usedHeight = rows * cell.height;
  return {
    cellWidth: cell.width,
    cellHeight: cell.height,
    rightMargin: Math.max(0, sourceSize.width - usedWidth),
    bottomMargin: Math.max(0, sourceSize.height - usedHeight),
  };
});

function currentGridSlotFrames(): string[] {
  const columns = gridCount(form.grid.columns);
  const rows = gridCount(form.grid.rows);
  if (columns <= 0 || rows <= 0 || columns * rows > 4096) return [];
  const empty = new Set(splitKeyList(form.emptyKeys));
  return gridSlotKeys(columns, rows).filter((key) => !empty.has(key));
}

function sameFrames(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((key, index) => key === right[index]);
}

function syncSequencesWithGrid(): void {
  const next = currentGridSlotFrames();
  if (next.length === 0) return;
  const previous = lastGridSlotFrames;
  for (const sequence of form.sequences) {
    const frames = splitKeyList(sequence.frames);
    if (frames.length === 0 || (previous.length > 0 && sameFrames(frames, previous))) {
      sequence.frames = next.join(", ");
    }
  }
  if (form.mode === "grid" && form.sequences.length === 0) {
    form.sequences.push({ ...emptySequenceForm(), frames: next.join(", ") });
  }
  lastGridSlotFrames = next;
}

function applyRegularGridLayout(): boolean {
  if (form.mode !== "grid") return false;
  // Regular grids divide the whole source image; offsets/gaps are never used.
  form.grid.originX = "0";
  form.grid.originY = "0";
  form.grid.gapX = "0";
  form.grid.gapY = "0";
  if (!sourceSize) return false;
  const cell = autoGridCell(form.grid, sourceSize);
  if (!cell) return false;
  form.grid.cellW = String(cell.width);
  form.grid.cellH = String(cell.height);
  return true;
}

watch(
  () => [
    form.mode,
    form.grid.columns,
    form.grid.rows,
    sourceSize?.width ?? 0,
    sourceSize?.height ?? 0,
  ],
  () => {
    if (form.mode !== "grid") return;
    applyRegularGridLayout();
    syncSequencesWithGrid();
  },
);

watch(
  () => form.emptyKeys,
  () => {
    if (form.mode === "grid") lastGridSlotFrames = currentGridSlotFrames();
  },
);

onMounted(() => {
  if (form.mode !== "grid") return;
  lastGridSlotFrames = currentGridSlotFrames();
  applyRegularGridLayout();
  syncSequencesWithGrid();
});

const framesJsonOpen = ref(false);
const framesJsonText = ref("");
const framesJsonError = ref<string | null>(null);

watch(
  () => form,
  () => {
    framesJsonOpen.value = false;
    framesJsonError.value = null;
    framesJsonText.value = "";
  },
);

function addFrame(): void {
  form.frames.push(emptyFrameForm());
}

function removeFrame(index: number): void {
  form.frames.splice(index, 1);
}

function addSequence(): void {
  form.sequences.push(emptySequenceForm());
}

function removeSequence(index: number): void {
  form.sequences.splice(index, 1);
}

function openFramesJson(): void {
  framesJsonOpen.value = true;
  framesJsonError.value = null;
  framesJsonText.value = formatFramesJson(built.value.spec.frames ?? []);
}

function toggleFramesJson(): void {
  if (framesJsonOpen.value) {
    framesJsonOpen.value = false;
    return;
  }
  openFramesJson();
}

function applyFramesJson(): void {
  const parsed = parseFramesJson(framesJsonText.value);
  if (parsed.error || !parsed.frames) {
    framesJsonError.value = parsed.error ?? "无法解析帧列表";
    return;
  }
  form.frames = parsed.frames.map(frameFormFromSpec);
  framesJsonError.value = null;
  framesJsonText.value = formatFramesJson(parsed.frames);
  notify({ kind: "success", title: `已从 JSON 载入 ${parsed.frames.length} 帧` });
}

function refreshFramesJson(): void {
  framesJsonError.value = null;
  framesJsonText.value = formatFramesJson(built.value.spec.frames ?? []);
}

function gridCount(text: string): number {
  const value = Number(text.trim());
  return Number.isSafeInteger(value) && value > 0 ? value : 0;
}

function fillSequenceFrames(sequence: SequenceForm): void {
  let keys: string[] = [];
  if (form.mode === "grid") {
    const columns = gridCount(form.grid.columns);
    const rows = gridCount(form.grid.rows);
    if (columns <= 0 || rows <= 0) {
      notify({ kind: "warning", title: "请先填写有效的网格列数与行数" });
      return;
    }
    if (columns * rows > 4096) {
      notify({ kind: "warning", title: "槽位超过 4096，请手动输入帧键" });
      return;
    }
    keys = gridSlotKeys(columns, rows);
  } else {
    keys = form.frames.map((frame) => frame.key.trim()).filter((key) => key.length > 0);
    if (keys.length === 0) {
      notify({ kind: "warning", title: "请先添加帧并填写帧键" });
      return;
    }
  }
  sequence.frames = keys.join(", ");
}
</script>

<template>
  <div class="flex flex-col gap-3">
    <label class="flex flex-wrap items-center gap-2 text-sm">
      模式
      <select v-model="form.mode" class="select select-sm min-w-0 max-w-full">
        <option v-for="mode in FRAME_MODES" :key="mode" :value="mode">
          {{ label(FRAME_MODE_LABELS, mode) }}
        </option>
      </select>
    </label>

    <div v-if="form.mode === 'single'" class="rounded bg-base-200/60 p-3 text-xs text-base-content/70">
      单图模式：整个主文件作为一个内容单位 f00，不创建 Sequence。
    </div>

    <template v-else>
      <div v-if="form.mode === 'grid'" class="flex flex-col gap-2">
        <div class="rounded bg-base-200/60 px-2 py-1.5 text-[11px] text-base-content/70">
          <template v-if="sourceSize">
            源图 {{ sourceSize.width }}×{{ sourceSize.height }}，填写列数和行数即可；单元格按整图均分自动计算，不使用偏移或间隙。
          </template>
          <template v-else>
            未获取到源图尺寸，请手动填写单元格宽高（原点与间隙固定为 0）。
          </template>
        </div>

        <div class="grid gap-2 text-xs sm:grid-cols-3">
          <label class="form-control">
            <span class="mb-1 whitespace-nowrap text-base-content/60">列数 columns</span>
            <input
              v-model="form.grid.columns"
              class="input input-xs"
              inputmode="numeric"
              placeholder="例如 4"
            />
          </label>
          <label class="form-control">
            <span class="mb-1 whitespace-nowrap text-base-content/60">行数 rows</span>
            <input
              v-model="form.grid.rows"
              class="input input-xs"
              inputmode="numeric"
              placeholder="例如 2"
            />
          </label>
          <label class="form-control">
            <span class="mb-1 whitespace-nowrap text-base-content/60">顺序 order</span>
            <select v-model="form.grid.order" class="select select-xs">
              <option value="row_major">{{ label(GRID_ORDER_LABELS, "row_major") }}</option>
              <option value="column_major">{{ label(GRID_ORDER_LABELS, "column_major") }}</option>
            </select>
          </label>
        </div>

        <div
          v-if="gridAutoSummary"
          class="rounded border border-base-300 px-2 py-1 text-[11px] text-base-content/70"
        >
          每格 {{ gridAutoSummary.cellWidth }}×{{ gridAutoSummary.cellHeight }}，右侧余量
          {{ gridAutoSummary.rightMargin }}px，底部余量 {{ gridAutoSummary.bottomMargin }}px
        </div>

        <div v-if="!sourceSize" class="grid gap-2 text-xs sm:grid-cols-2">
          <label class="form-control">
            <span class="mb-1 whitespace-nowrap text-base-content/60">单元格宽 cell.w</span>
            <input v-model="form.grid.cellW" class="input input-xs" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 whitespace-nowrap text-base-content/60">单元格高 cell.h</span>
            <input v-model="form.grid.cellH" class="input input-xs" inputmode="numeric" />
          </label>
        </div>

        <label class="form-control text-xs">
          <span class="mb-1 text-base-content/60">已确认空槽帧键 empty_keys（逗号或换行分隔）</span>
          <textarea v-model="form.emptyKeys" rows="2" class="textarea textarea-xs font-mono"></textarea>
        </label>
      </div>

      <template v-else>
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-sm font-medium">{{ form.mode === "explicit" ? "显式帧列表" : "多文件帧列表" }}</h3>
          <div class="flex gap-1">
            <button type="button" class="btn btn-outline btn-xs" @click="addFrame">添加帧</button>
            <button type="button" class="btn btn-ghost btn-xs" @click="toggleFramesJson">
              {{ framesJsonOpen ? "收起 JSON" : "以 JSON 编辑" }}
            </button>
          </div>
        </div>
        <div v-if="framesJsonOpen" class="flex flex-col gap-1 rounded border border-base-300 p-2">
          <textarea v-model="framesJsonText" rows="10" class="textarea textarea-xs w-full font-mono"></textarea>
          <div v-if="framesJsonError" class="text-xs text-error">{{ framesJsonError }}</div>
          <div class="flex flex-wrap gap-2">
            <button type="button" class="btn btn-primary btn-xs" @click="applyFramesJson">应用 JSON 到列表</button>
            <button type="button" class="btn btn-ghost btn-xs" @click="refreshFramesJson">用当前列表刷新 JSON</button>
          </div>
        </div>
        <div v-if="form.frames.length === 0" class="text-xs text-base-content/60">
          还没有帧。显式模式必须填写矩形；多文件模式省略矩形时取对应文件整图。
        </div>
        <div
          v-for="(frame, index) in form.frames"
          :key="index"
          class="flex flex-col gap-2 rounded border border-base-300 p-2"
        >
          <div class="flex flex-wrap items-end gap-2 text-xs">
            <label class="form-control">
              <span class="mb-1 text-base-content/60">#{{ index + 1 }} 帧键</span>
              <input v-model="frame.key" class="input input-xs w-24 font-mono" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">源文件角色</span>
              <select v-model="frame.source_file" class="select select-xs">
                <option v-for="role in FRAME_SOURCE_ROLES" :key="role" :value="role">{{ role }}</option>
              </select>
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">序号</span>
              <input v-model="frame.source_file_ordinal" class="input input-xs w-14" inputmode="numeric" />
            </label>
            <label class="flex items-center gap-1 pb-1">
              <input v-model="frame.rotated" type="checkbox" class="checkbox checkbox-xs" />
              旋转 90°
            </label>
            <label class="flex items-center gap-1 pb-1">
              <input v-model="frame.empty" type="checkbox" class="checkbox checkbox-xs" />
              空帧
            </label>
            <button type="button" class="btn btn-ghost btn-xs ml-auto text-error" @click="removeFrame(index)">移除</button>
          </div>
          <div class="grid gap-2 text-xs sm:grid-cols-4">
            <label class="form-control">
              <span class="mb-1 text-base-content/60">rect.x</span>
              <input v-model="frame.x" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">rect.y</span>
              <input v-model="frame.y" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">rect.width</span>
              <input v-model="frame.width" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">rect.height</span>
              <input v-model="frame.height" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">trim.x</span>
              <input v-model="frame.trimX" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">trim.y</span>
              <input v-model="frame.trimY" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">trim.width</span>
              <input v-model="frame.trimWidth" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">trim.height</span>
              <input v-model="frame.trimHeight" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">source_size.w</span>
              <input v-model="frame.sourceWidth" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">source_size.h</span>
              <input v-model="frame.sourceHeight" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">pivot.x</span>
              <input v-model="frame.pivotX" class="input input-xs" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-base-content/60">pivot.y</span>
              <input v-model="frame.pivotY" class="input input-xs" inputmode="numeric" />
            </label>
          </div>
        </div>
      </template>

      <div class="flex items-center justify-between gap-2">
        <h3 class="text-sm font-medium">播放序列</h3>
        <button type="button" class="btn btn-outline btn-xs" @click="addSequence">添加序列</button>
      </div>
      <div v-if="form.sequences.length === 0" class="text-xs text-base-content/60">
        规则网格、显式帧和多文件模式至少需要一个序列（例如 default）。
      </div>
      <div
        v-for="(sequence, index) in form.sequences"
        :key="index"
        class="flex flex-col gap-2 rounded border border-base-300 p-2"
      >
        <div class="flex flex-wrap items-end gap-2 text-xs">
          <label class="form-control">
            <span class="mb-1 text-base-content/60">名称</span>
            <input v-model="sequence.name" class="input input-xs w-32" />
          </label>
          <label class="flex items-center gap-1 pb-1">
            <input v-model="sequence.loop" type="checkbox" class="checkbox checkbox-xs" />
            循环播放
          </label>
          <button type="button" class="btn btn-ghost btn-xs ml-auto text-error" @click="removeSequence(index)">移除</button>
        </div>
        <label class="form-control text-xs">
          <span class="mb-1 text-base-content/60">frames（帧键列表，逗号或换行分隔，允许重复）</span>
          <textarea v-model="sequence.frames" rows="2" class="textarea textarea-xs w-full font-mono"></textarea>
        </label>
        <div class="flex flex-wrap items-end gap-2 text-xs">
          <button type="button" class="btn btn-ghost btn-xs" @click="fillSequenceFrames(sequence)">填入当前槽位键</button>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">计时方式</span>
            <select v-model="sequence.timingMode" class="select select-xs">
              <option value="fps">FPS</option>
              <option value="frame_durations_ms">逐帧时长 (ms)</option>
            </select>
          </label>
          <label v-if="sequence.timingMode === 'fps'" class="form-control">
            <span class="mb-1 text-base-content/60">fps</span>
            <input v-model="sequence.fps" class="input input-xs w-20" inputmode="decimal" />
          </label>
          <label v-else class="form-control">
            <span class="mb-1 text-base-content/60">frame_durations_ms（与 frames 等长）</span>
            <input v-model="sequence.durations" class="input input-xs w-48 font-mono" placeholder="100, 100, 120" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">pivot.x</span>
            <input v-model="sequence.pivotX" class="input input-xs w-16" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">pivot.y</span>
            <input v-model="sequence.pivotY" class="input input-xs w-16" inputmode="numeric" />
          </label>
        </div>
      </div>
    </template>

    <div v-if="formIssues.length" class="alert alert-warning alert-soft text-xs">
      <div>
        <div class="font-medium">表单中有无法解析的字段（修正后才能预演）</div>
        <ul class="list-disc pl-5">
          <li v-for="(issue, index) in formIssues" :key="index">{{ issue }}</li>
        </ul>
      </div>
    </div>
    <JsonDetails :value="built.spec" label="查看将提交的 frame_structure" />
  </div>
</template>
