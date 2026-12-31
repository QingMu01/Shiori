<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/ui/Badge.vue";
import DraftPreviewPanel from "../components/import/DraftPreviewPanel.vue";
import ErrorNotice from "../components/ui/ErrorNotice.vue";
import JsonDetails from "../components/ui/JsonDetails.vue";
import PlaybackStage from "../components/ui/PlaybackStage.vue";
import { api } from "../core/api.ts";
import { formatBytes, formatDuration, formatTime, shortId } from "../core/format.ts";
import {
  buildFrameStructure,
  defaultFrameStructureForm,
  emptyFrameForm,
  emptySequenceForm,
  formFromSpec,
  formatFramesJson,
  frameFormFromSpec,
  gridSlotKeys,
  parseFramesJson,
  playbackCursorAt,
  playbackTimeline,
  timelineDurationMs,
  type FrameStructureForm,
  type PlaybackStep,
  type SequenceForm,
} from "../core/assets/frameStructure.ts";
import {
  ADDITIONAL_FILE_ROLES,
  buildImportManifestItem,
  buildPreviewOptions,
  defaultImportManifestForm,
  type ImportManifestForm,
} from "../core/import/import.ts";
import { isFrameImageUpload } from "../core/import/importSources.ts";
import { playbackProgress } from "../core/assets/playbackStage.ts";
import {
  ASSET_CLASS_LABELS,
  BACKGROUND_LABELS,
  DETECT_SOURCE_LABELS,
  FRAME_MODE_LABELS,
  GRID_ORDER_LABELS,
  JOB_STATUS_LABELS,
  label,
  warningLabel,
} from "../core/labels.ts";
import {
  getActiveLibraryId,
  newIdempotencyKey,
  normalizeError,
} from "../core/transport.ts";
import { resolveImportTargetLibrary } from "../core/workspace.ts";
import type {
  ApiError,
  DetectFrameStructureCandidate,
  DetectFrameStructureResult,
  FrameStructureSummary,
  ImportDraftItem,
  ImportPlanItemResult,
  ImportPlanResult,
  ImportRootInfo,
  JobStatus,
  JobView,
  PreviewBackground,
} from "../core/types/index.ts";
import { connection, libraryDisplayName } from "../stores/connection.ts";
import { registerLibrarySwitchGuard } from "../stores/librarySwitchGuard.ts";
import { goTo, openAsset, openJob } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";
import { workspace } from "../stores/workspace.ts";

const FRAME_SOURCE_ROLES = ["primary", ...ADDITIONAL_FILE_ROLES] as const;
const FRAME_MODES = ["single", "grid", "explicit", "files"] as const;
const BACKGROUNDS: readonly PreviewBackground[] = ["checkerboard", "light", "dark"];
const JOB_POLL_MS = 1500;

// --- target library ---------------------------------------------------------

const legacyLibraryId = ref<string | null>(getActiveLibraryId());
let switchAbortGeneration = 0;

/** Pins the legacy root-import flow to the library active when it started. */
function targetLibrary(): string | null {
  const resolved = resolveImportTargetLibrary({
    wizardLibraryId: legacyLibraryId.value,
    activeLibraryId: getActiveLibraryId(),
  });
  if (!resolved.libraryId) return null;
  if (!legacyLibraryId.value) legacyLibraryId.value = resolved.libraryId;
  return resolved.libraryId;
}

const targetLibraryLabel = computed(() => {
  const id = legacyLibraryId.value;
  if (!id) return "未选择素材库";
  const library = workspace.libraries.find((item) => item.library_id === id);
  if (library) {
    const name = library.name?.trim();
    return name ? `${name}（${library.alias}）` : library.alias;
  }
  if (connection.activeLibraryId === id) return libraryDisplayName.value;
  return id.slice(0, 8);
});

// --- import roots and source -------------------------------------------------

const roots = ref<ImportRootInfo[]>([]);
const rootsError = ref<ApiError | null>(null);
const rootsLoading = ref(false);
const rootId = ref("");
const manifestForm = reactive<ImportManifestForm>(defaultImportManifestForm());
const frameForm = ref<FrameStructureForm>(defaultFrameStructureForm());

async function loadRoots(): Promise<void> {
  rootsLoading.value = true;
  rootsError.value = null;
  try {
    const result = await api.adminImportRootList(targetLibrary() ?? undefined);
    roots.value = result.roots;
    if (!result.roots.some((root) => root.root_id === rootId.value)) {
      rootId.value = result.roots[0]?.root_id ?? "";
    }
  } catch (caught) {
    rootsError.value = normalizeError(caught);
  } finally {
    rootsLoading.value = false;
  }
}

function addFile(): void {
  manifestForm.files.push({ role: "attachment", source: "", name: "" });
}

function removeFile(index: number): void {
  manifestForm.files.splice(index, 1);
}

// --- detection ---------------------------------------------------------------

const detection = ref<DetectFrameStructureResult | null>(null);
const selectedCandidateId = ref("");
const detectLoading = ref(false);
const detectError = ref<ApiError | null>(null);
let detectGeneration = 0;

function applyCandidate(candidate: DetectFrameStructureCandidate): void {
  selectedCandidateId.value = candidate.candidate_id;
  frameForm.value = formFromSpec(candidate.frame_structure);
  framesJsonOpen.value = false;
  framesJsonError.value = null;
  clearPlan();
}

async function detect(): Promise<void> {
  const root = rootId.value;
  const source = manifestForm.source.trim();
  if (!root || !source) {
    notify({ kind: "warning", title: "请先选择导入根并填写相对源文件路径" });
    return;
  }
  const current = ++detectGeneration;
  const target = targetLibrary();
  detectLoading.value = true;
  detectError.value = null;
  clearPlan();
  detection.value = null;
  selectedCandidateId.value = "";
  try {
    const outcome = await api.detectFrameStructure({ root_id: root, source }, target ?? undefined);
    if (current !== detectGeneration) return;
    if (rootId.value !== root || manifestForm.source.trim() !== source) return;
    detection.value = outcome;
    const first = outcome.candidates[0];
    if (first) applyCandidate(first);
  } catch (caught) {
    if (current !== detectGeneration) return;
    detectError.value = normalizeError(caught);
  } finally {
    if (current === detectGeneration) detectLoading.value = false;
  }
}

function useSingle(): void {
  const single = detection.value?.candidates.find((candidate) => candidate.source_kind === "single");
  if (single) {
    applyCandidate(single);
    return;
  }
  frameForm.value = defaultFrameStructureForm();
  selectedCandidateId.value = "";
  clearPlan();
}

// --- frame structure editor --------------------------------------------------

const built = computed(() => buildFrameStructure(frameForm.value));
const formIssues = computed(() => built.value.issues);

const framesJsonOpen = ref(false);
const framesJsonText = ref("");
const framesJsonError = ref<string | null>(null);

function addFrame(): void {
  frameForm.value.frames.push(emptyFrameForm());
}

function removeFrame(index: number): void {
  frameForm.value.frames.splice(index, 1);
}

function addSequence(): void {
  frameForm.value.sequences.push(emptySequenceForm());
}

function removeSequence(index: number): void {
  frameForm.value.sequences.splice(index, 1);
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
  frameForm.value.frames = parsed.frames.map(frameFormFromSpec);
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
  if (frameForm.value.mode === "grid") {
    const columns = gridCount(frameForm.value.grid.columns);
    const rows = gridCount(frameForm.value.grid.rows);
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
    keys = frameForm.value.frames.map((frame) => frame.key.trim()).filter((key) => key.length > 0);
    if (keys.length === 0) {
      notify({ kind: "warning", title: "请先添加帧并填写帧键" });
      return;
    }
  }
  sequence.frames = keys.join(", ");
}

function summaryText(summary: FrameStructureSummary): string {
  const parts = [label(FRAME_MODE_LABELS, summary.mode), `${summary.slot_count} 槽`];
  if (summary.empty_slot_count > 0) parts.push(`${summary.empty_slot_count} 空槽`);
  if (summary.cell_width !== undefined && summary.cell_height !== undefined) {
    parts.push(`${summary.cell_width}×${summary.cell_height}`);
  }
  if (summary.playback_frame_count !== undefined) parts.push(`${summary.playback_frame_count} 帧`);
  if (summary.fps !== undefined) parts.push(`${summary.fps} fps`);
  if (summary.frame_durations_ms?.length) parts.push(`逐帧 ${summary.frame_durations_ms.join("/")} ms`);
  if (summary.total_duration_ms !== undefined) parts.push(formatDuration(summary.total_duration_ms));
  if (summary.loop !== undefined) parts.push(summary.loop ? "循环" : "单次");
  if (summary.default_sequence) parts.push(`序列 ${summary.default_sequence}`);
  return parts.join(" · ");
}

// --- preview and draft -------------------------------------------------------

const background = ref<PreviewBackground>("checkerboard");
const columnsText = ref("4");
const planResult = ref<ImportPlanResult | null>(null);
const planStale = ref(false);
const planLoading = ref(false);
const planError = ref<ApiError | null>(null);
let planGeneration = 0;

const previewOptions = computed(() => buildPreviewOptions(background.value, columnsText.value));
const planItem = computed<ImportPlanItemResult | null>(() => planResult.value?.items[0] ?? null);
const draft = computed<ImportDraftItem | null>(() =>
  planItem.value?.ok ? (planItem.value.draft ?? null) : null,
);
const draftId = computed(() => planResult.value?.draft_id ?? "");
const canPlan = computed(
  () => rootId.value !== "" && manifestForm.source.trim() !== "" && formIssues.value.length === 0,
);

async function runPlan(): Promise<void> {
  if (!canPlan.value) return;
  const current = ++planGeneration;
  stopPlayback();
  planLoading.value = true;
  planError.value = null;
  const params = {
    root_id: rootId.value,
    manifest: {
      items: [
        buildImportManifestItem(
          manifestForm,
          isFrameImageUpload(manifestForm.source) ? built.value.spec : undefined,
        ),
      ],
    },
    preview_options: previewOptions.value,
  };
  try {
    const outcome = await api.assetsImportPlan(
      params,
      newIdempotencyKey("assets.import.plan"),
      targetLibrary() ?? undefined,
    );
    if (current !== planGeneration) return;
    planResult.value = outcome;
    planStale.value = false;
    committedDraftId.value = "";
    commitKey.value = null;
    commitDraftId.value = null;
    commitError.value = null;
    resetPlayback();
  } catch (caught) {
    if (current !== planGeneration) return;
    planResult.value = null;
    planStale.value = false;
    planError.value = normalizeError(caught);
  } finally {
    if (current === planGeneration) planLoading.value = false;
  }
}

function onPreviewOptionChange(): void {
  if (planResult.value || planLoading.value) {
    if (canPlan.value) void runPlan();
    else planStale.value = true;
  }
}

function clearPlan(): void {
  planGeneration += 1;
  planLoading.value = false;
  planError.value = null;
  stopPlayback();
  planResult.value = null;
  planStale.value = false;
  commitError.value = null;
  committedDraftId.value = "";
  commitKey.value = null;
  commitDraftId.value = null;
}

// --- playback preview --------------------------------------------------------

const defaultSequence = computed(() => {
  const current = draft.value;
  if (!current || current.sequences.length === 0) return null;
  const name = current.frame_structure_summary.default_sequence;
  if (name) {
    const matched = current.sequences.find((sequence) => sequence.name === name);
    if (matched) return matched;
  }
  return current.sequences.find((sequence) => sequence.name === "default") ?? current.sequences[0] ?? null;
});
const timeline = computed<PlaybackStep[]>(() =>
  defaultSequence.value ? playbackTimeline(defaultSequence.value) : [],
);
const totalDurationMs = computed(() =>
  timeline.value.length > 0
    ? timelineDurationMs(timeline.value)
    : (draft.value?.frame_structure_summary.total_duration_ms ?? 0),
);
const loopPlayback = computed(() => defaultSequence.value?.loop === true);
const elapsedMs = ref(0);
const playing = ref(false);
let raf: number | null = null;
let lastTimestamp = 0;

const cursor = computed(() => playbackCursorAt(timeline.value, elapsedMs.value, loopPlayback.value));
const activeStep = computed(() => cursor.value.step);
const activeKey = computed(() => activeStep.value?.frame_key ?? null);
const activePosition = computed(() => activeStep.value?.position ?? null);
const filmstripPreview = computed(
  () => draft.value?.draft_previews.find((preview) => preview.kind === "filmstrip") ?? null,
);
const activeLabel = computed(() => {
  const step = activeStep.value;
  if (!step) return null;
  const frame = filmstripPreview.value?.frames[step.position];
  return frame?.label ?? step.position + 1;
});
const elapsedDisplay = computed(() => {
  const total = totalDurationMs.value;
  if (total <= 0) return 0;
  return loopPlayback.value ? elapsedMs.value % total : Math.min(elapsedMs.value, total);
});
const playbackProgressValue = computed(
  () => playbackProgress(elapsedMs.value, totalDurationMs.value, loopPlayback.value) * 100,
);

function stopPlayback(): void {
  playing.value = false;
  if (raf !== null) {
    window.cancelAnimationFrame(raf);
    raf = null;
  }
  lastTimestamp = 0;
}

function resetPlayback(): void {
  stopPlayback();
  elapsedMs.value = 0;
}

function tick(timestamp: number): void {
  if (!playing.value) {
    raf = null;
    return;
  }
  if (lastTimestamp !== 0) elapsedMs.value += Math.max(0, timestamp - lastTimestamp);
  lastTimestamp = timestamp;
  const current = playbackCursorAt(timeline.value, elapsedMs.value, loopPlayback.value);
  if (current.finished) {
    if (!loopPlayback.value) elapsedMs.value = totalDurationMs.value;
    playing.value = false;
    raf = null;
    return;
  }
  raf = window.requestAnimationFrame(tick);
}

function togglePlayback(): void {
  if (timeline.value.length === 0 || totalDurationMs.value <= 0) return;
  if (playing.value) {
    stopPlayback();
    return;
  }
  if (!loopPlayback.value && elapsedMs.value >= totalDurationMs.value) elapsedMs.value = 0;
  playing.value = true;
  lastTimestamp = 0;
  raf = window.requestAnimationFrame(tick);
}

function seekTo(step: PlaybackStep): void {
  stopPlayback();
  elapsedMs.value = step.start_ms;
}

// A new draft or default sequence restarts the stage at its first frame.
watch([draftId, () => defaultSequence.value?.name ?? ""], () => {
  resetPlayback();
});

// --- commit and job polling --------------------------------------------------

const committing = ref(false);
const commitError = ref<ApiError | null>(null);
const committedDraftId = ref("");
const commitKey = ref<string | null>(null);
const commitDraftId = ref<string | null>(null);
const committed = computed(
  () => committedDraftId.value !== "" && committedDraftId.value === draftId.value,
);

const jobId = ref<string | null>(null);
const job = ref<JobView | null>(null);
const jobError = ref<ApiError | null>(null);
const jobLoading = ref(false);
let jobTimer: ReturnType<typeof setTimeout> | null = null;
let viewActive = true;

function stopJobTimer(): void {
  if (jobTimer !== null) {
    clearTimeout(jobTimer);
    jobTimer = null;
  }
}

function isTerminalJob(status: JobStatus): boolean {
  return status === "succeeded" || status === "partial" || status === "failed" || status === "cancelled";
}

async function loadJob(id: string): Promise<void> {
  jobLoading.value = true;
  try {
    const result = await api.jobsGet(id, targetLibrary() ?? undefined);
    if (jobId.value === id) {
      job.value = result;
      jobError.value = null;
    }
  } catch (caught) {
    if (jobId.value === id) jobError.value = normalizeError(caught);
  } finally {
    if (jobId.value === id) jobLoading.value = false;
  }
}

async function pollJob(id: string): Promise<void> {
  stopJobTimer();
  if (jobId.value !== id) return;
  await loadJob(id);
  if (jobId.value !== id) return;
  if (job.value && isTerminalJob(job.value.status)) return;
  if (jobError.value || !viewActive) return;
  jobTimer = setTimeout(() => {
    void pollJob(id);
  }, JOB_POLL_MS);
}

async function startJob(id: string): Promise<void> {
  jobId.value = id;
  job.value = null;
  jobError.value = null;
  await pollJob(id);
}

function refreshCurrentJob(): void {
  if (jobId.value) void loadJob(jobId.value);
}

function openCurrentJob(): void {
  if (jobId.value) openJob(jobId.value, legacyLibraryId.value);
}

async function commitImport(): Promise<void> {
  const id = draftId.value;
  if (!id || planStale.value || committed.value || committing.value || planLoading.value) return;
  committing.value = true;
  commitError.value = null;
  if (commitKey.value === null || commitDraftId.value !== id) {
    commitKey.value = newIdempotencyKey("assets.import.commit");
    commitDraftId.value = id;
  }
  const abortAt = switchAbortGeneration;
  try {
    const result = await api.assetsImportCommit(
      { draft_id: id },
      commitKey.value ?? undefined,
      targetLibrary() ?? undefined,
    );
    if (switchAbortGeneration !== abortAt) return;
    committedDraftId.value = result.draft_id;
    notify({ kind: "success", title: `导入已提交，任务 ${shortId(result.job_id)} 已排队` });
    await startJob(result.job_id);
  } catch (caught) {
    commitError.value = normalizeError(caught);
    notifyError("提交导入失败", caught);
  } finally {
    committing.value = false;
  }
}

function jobStatusTone(status: JobStatus): "ghost" | "info" | "success" | "warning" | "error" | "neutral" {
  switch (status) {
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

// --- target-switch guard and lifecycle --------------------------------------

let unregisterGuard: (() => void) | null = null;

function pendingLegacyImportWork(): string | null {
  if (committing.value) return "当前高级导入正在提交，切换素材库会中断提交确认。";
  if (detectLoading.value || planLoading.value) {
    return "当前高级导入正在检测或预演，切换素材库会取消未完成操作。";
  }
  if (planResult.value && !committed.value) {
    return "当前高级导入草稿尚未提交，切换素材库会丢弃草稿预演。";
  }
  return null;
}

function abortPendingLegacyWork(): void {
  switchAbortGeneration += 1;
  detectGeneration += 1;
  planGeneration += 1;
  detectLoading.value = false;
  planLoading.value = false;
  detectError.value = null;
  detection.value = null;
  selectedCandidateId.value = "";
  clearPlan();
  // A committed job keeps running on its own library Core; only local draft
  // preview and detection state are discarded here.
}

onMounted(() => {
  unregisterGuard = registerLibrarySwitchGuard({
    reason: pendingLegacyImportWork,
    abort: abortPendingLegacyWork,
  });
  void loadRoots();
});

onActivated(() => {
  viewActive = true;
  if (jobId.value && (job.value === null || !isTerminalJob(job.value.status))) {
    void pollJob(jobId.value);
  }
});

onDeactivated(() => {
  viewActive = false;
  stopJobTimer();
  stopPlayback();
});

onBeforeUnmount(() => {
  viewActive = false;
  stopJobTimer();
  stopPlayback();
  unregisterGuard?.();
  unregisterGuard = null;
});

// A different source or root invalidates detection and any draft preview.
watch([rootId, () => manifestForm.source], () => {
  detectGeneration += 1;
  detectLoading.value = false;
  detectError.value = null;
  detection.value = null;
  selectedCandidateId.value = "";
  clearPlan();
});

// Any form edit invalidates an in-flight plan and makes an existing draft stale.
watch(
  [manifestForm, frameForm],
  () => {
    if (planLoading.value) {
      planGeneration += 1;
      planLoading.value = false;
    }
    if (planResult.value) planStale.value = true;
  },
  { deep: true },
);
</script>

<template>
  <div class="mx-auto flex max-w-6xl flex-col gap-4">
    <div class="rounded-box border border-base-300 bg-base-100 px-3 py-2 text-xs text-base-content/70">
      目标素材库：
      <span class="font-medium text-base-content">{{ targetLibraryLabel }}</span>
      <span v-if="legacyLibraryId" class="ml-1 font-mono text-[11px] text-base-content/60" :title="legacyLibraryId">
        {{ legacyLibraryId }}
      </span>
      <span class="ml-2">检测、预演、提交与任务进度均固定在该库；切换素材库前会要求确认并中止未提交的本地草稿。</span>
    </div>
    <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)]">
      <div class="flex flex-col gap-4">
        <section class="card bg-base-100 shadow-sm">
          <div class="card-body gap-3">
            <div class="flex items-center justify-between">
              <h2 class="card-title text-base">来源与自动检测</h2>
              <button type="button" class="btn btn-ghost btn-xs" :disabled="rootsLoading" @click="loadRoots">
                刷新导入根
              </button>
            </div>
            <ErrorNotice v-if="rootsError" :error="rootsError" title="读取导入根失败" />
            <div v-else-if="!rootsLoading && roots.length === 0" class="alert alert-info alert-soft text-sm">
              <div>
                还没有授权导入根。
                <button type="button" class="link" @click="goTo('settings')">前往管理设置的“导入根”</button>
                添加目录后再导入。
              </div>
            </div>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">导入根</span>
              <select v-model="rootId" class="select select-sm w-full">
                <option value="">（请选择）</option>
                <option v-for="root in roots" :key="root.root_id" :value="root.root_id">
                  {{ root.label ? `${root.label} — ` : "" }}{{ root.path }}
                </option>
              </select>
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">主源文件（相对导入根，使用 / 分隔）</span>
              <input v-model="manifestForm.source" class="input input-sm w-full font-mono" placeholder="a/upward_burst.png" />
            </label>

            <details class="rounded border border-base-300 p-2">
              <summary class="cursor-pointer text-xs text-base-content/70">
                附加文件（可选，用于多文件资产）{{ manifestForm.files.length ? `（${manifestForm.files.length}）` : "" }}
              </summary>
              <div class="mt-2 flex flex-col gap-2">
                <div v-for="(file, index) in manifestForm.files" :key="index" class="flex flex-wrap items-end gap-2 text-xs">
                  <label class="form-control">
                    <span class="mb-1 text-base-content/60">角色</span>
                    <select v-model="file.role" class="select select-xs">
                      <option v-for="role in ADDITIONAL_FILE_ROLES" :key="role" :value="role">{{ role }}</option>
                    </select>
                  </label>
                  <label class="form-control min-w-40 flex-1">
                    <span class="mb-1 text-base-content/60">相对路径</span>
                    <input v-model="file.source" class="input input-xs w-full font-mono" placeholder="parts/body.png" />
                  </label>
                  <label class="form-control">
                    <span class="mb-1 text-base-content/60">显示名（可选）</span>
                    <input v-model="file.name" class="input input-xs w-36" />
                  </label>
                  <button type="button" class="btn btn-ghost btn-xs text-error" @click="removeFile(index)">移除</button>
                </div>
                <button type="button" class="btn btn-ghost btn-xs self-start" @click="addFile">添加附加文件</button>
              </div>
            </details>

            <div class="flex flex-wrap items-center gap-2">
              <button type="button" class="btn btn-primary btn-sm" :disabled="detectLoading" @click="detect">
                <span v-if="detectLoading" class="loading loading-spinner loading-xs"></span>
                自动检测
              </button>
              <span class="text-xs text-base-content/60">先尝试同级图集描述，再按透明投影、间隙与周期性给出候选；检测只生成候选。</span>
            </div>
            <ErrorNotice v-if="detectError" :error="detectError" title="自动检测失败" />

            <div v-if="detection" class="flex flex-col gap-2">
              <div class="text-xs text-base-content/60">
                源图 {{ detection.source_width }}×{{ detection.source_height }} ·
                <span class="font-mono" :title="detection.source_sha256">sha256 {{ detection.source_sha256.slice(0, 16) }}…</span>
              </div>
              <div
                v-for="candidate in detection.candidates"
                :key="candidate.candidate_id"
                class="rounded border p-2"
                :class="selectedCandidateId === candidate.candidate_id ? 'border-primary bg-primary/5' : 'border-base-300'"
              >
                <div class="flex flex-wrap items-center gap-2">
                  <span class="text-sm font-medium">{{ candidate.label }}</span>
                  <Badge :text="label(DETECT_SOURCE_LABELS, candidate.source_kind)" tone="ghost" />
                  <span class="text-xs tabular-nums">置信度 {{ Math.round(candidate.confidence * 100) }}%</span>
                  <button
                    type="button"
                    class="btn btn-xs ml-auto"
                    :class="selectedCandidateId === candidate.candidate_id ? 'btn-primary' : 'btn-outline'"
                    @click="applyCandidate(candidate)"
                  >
                    {{ selectedCandidateId === candidate.candidate_id ? "已采用" : "采用" }}
                  </button>
                </div>
                <div class="text-xs text-base-content/70">{{ summaryText(candidate.frame_structure_summary) }}</div>
                <div v-if="candidate.warnings.length" class="mt-1 flex flex-col gap-0.5 text-xs text-warning">
                  <div v-for="(warning, index) in candidate.warnings" :key="`${warning.code}:${index}`">
                    {{ warningLabel(warning.code) }}：{{ warning.message }}
                  </div>
                </div>
              </div>
              <button type="button" class="btn btn-ghost btn-xs self-start" @click="useSingle">设为单图模式</button>
            </div>
          </div>
        </section>

        <section class="card bg-base-100 shadow-sm">
          <div class="card-body gap-2">
            <h2 class="card-title text-base">元数据与位置（可选）</h2>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">标题</span>
              <input v-model="manifestForm.title" class="input input-sm w-full" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">摘要</span>
              <input v-model="manifestForm.summary" class="input input-sm w-full" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">描述</span>
              <textarea v-model="manifestForm.description" rows="3" class="textarea textarea-sm w-full"></textarea>
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">标签（逗号或换行分隔）</span>
              <input v-model="manifestForm.tags" class="input input-sm w-full" placeholder="向上爆发, 灰白, 爆发" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">库内位置（默认 /；非根路径在活跃资产间唯一，由 Core 校验）</span>
              <input v-model="manifestForm.placement" class="input input-sm w-full font-mono" placeholder="/effects/burst" />
            </label>
          </div>
        </section>
      </div>

      <section class="card bg-base-100 shadow-sm">
        <div class="card-body gap-3">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <h2 class="card-title text-base">帧结构与播放序列</h2>
            <span class="text-xs text-base-content/60">候选可载入后继续修正，最终校验由 Core 完成</span>
          </div>

          <label class="flex flex-wrap items-center gap-2 text-sm">
            模式
            <select v-model="frameForm.mode" class="select select-sm min-w-0 max-w-full">
              <option v-for="mode in FRAME_MODES" :key="mode" :value="mode">
                {{ label(FRAME_MODE_LABELS, mode) }}
              </option>
            </select>
          </label>

          <div v-if="frameForm.mode === 'single'" class="rounded bg-base-200/60 p-3 text-xs text-base-content/70">
            单图模式：整个主文件作为一个内容单位 f00，不创建 Sequence。
          </div>

          <template v-else>
            <div v-if="frameForm.mode === 'grid'" class="flex flex-col gap-2">
              <div class="grid gap-2 text-xs sm:grid-cols-4">
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">列数 columns</span>
                  <input v-model="frameForm.grid.columns" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">行数 rows</span>
                  <input v-model="frameForm.grid.rows" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">单元格宽 cell.w</span>
                  <input v-model="frameForm.grid.cellW" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">单元格高 cell.h</span>
                  <input v-model="frameForm.grid.cellH" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">原点 x</span>
                  <input v-model="frameForm.grid.originX" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">原点 y</span>
                  <input v-model="frameForm.grid.originY" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">间隙 x</span>
                  <input v-model="frameForm.grid.gapX" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">间隙 y</span>
                  <input v-model="frameForm.grid.gapY" class="input input-xs" inputmode="numeric" />
                </label>
                <label class="form-control">
                  <span class="mb-1 text-base-content/60">顺序</span>
                  <select v-model="frameForm.grid.order" class="select select-xs">
                    <option value="row_major">{{ label(GRID_ORDER_LABELS, "row_major") }}</option>
                    <option value="column_major">{{ label(GRID_ORDER_LABELS, "column_major") }}</option>
                  </select>
                </label>
              </div>
              <label class="form-control text-xs">
                <span class="mb-1 text-base-content/60">已确认空槽帧键 empty_keys（逗号或换行分隔）</span>
                <textarea v-model="frameForm.emptyKeys" rows="2" class="textarea textarea-xs font-mono"></textarea>
              </label>
            </div>

            <template v-else>
              <div class="flex items-center justify-between gap-2">
                <h3 class="text-sm font-medium">{{ frameForm.mode === "explicit" ? "显式帧列表" : "多文件帧列表" }}</h3>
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
              <div v-if="frameForm.frames.length === 0" class="text-xs text-base-content/60">
                还没有帧。显式模式必须填写矩形；多文件模式省略矩形时取对应文件整图。
              </div>
              <div
                v-for="(frame, index) in frameForm.frames"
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
            <div v-if="frameForm.sequences.length === 0" class="text-xs text-base-content/60">
              规则网格、显式帧和多文件模式至少需要一个序列（例如 default）。
            </div>
            <div
              v-for="(sequence, index) in frameForm.sequences"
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
      </section>
    </div>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">预演与提交</h2>
        <div class="flex flex-wrap items-center gap-2">
          <label class="flex items-center gap-1 text-xs whitespace-nowrap">
            底色
            <select v-model="background" class="select select-xs" @change="onPreviewOptionChange">
              <option v-for="item in BACKGROUNDS" :key="item" :value="item">{{ label(BACKGROUND_LABELS, item) }}</option>
            </select>
          </label>
          <label class="flex items-center gap-1 text-xs whitespace-nowrap">
            列数
            <input v-model="columnsText" class="input input-xs w-16" inputmode="numeric" @change="onPreviewOptionChange" />
          </label>
          <button type="button" class="btn btn-primary btn-sm" :disabled="!canPlan || planLoading" @click="runPlan">
            <span v-if="planLoading" class="loading loading-spinner loading-xs"></span>
            {{ planResult ? "重新预演" : "预演" }}
          </button>
        </div>
        <div class="text-xs text-base-content/60">
          预演调用 assets.import.plan：不创建权威资产，只创建 1 小时草稿与草稿预览；确认后“提交导入”才会创建导入任务。
        </div>
        <ErrorNotice v-if="planError" :error="planError" title="预演失败" />
        <div v-if="planStale && planResult" class="alert alert-warning alert-soft text-xs">
          <div>表单在最近一次预演后已修改，请重新预演后再提交。</div>
        </div>

        <template v-if="planResult">
          <div class="flex flex-wrap items-center gap-2 text-xs">
            <span>草稿 <span class="font-mono">{{ shortId(planResult.draft_id) }}</span></span>
            <span class="text-base-content/60">过期 {{ formatTime(planResult.expires_at) }}</span>
            <Badge
              :text="`成功 ${planResult.success_count} / 失败 ${planResult.failure_count}`"
              :tone="planResult.status === 'succeeded' ? 'success' : planResult.status === 'partial' ? 'warning' : 'error'"
            />
            <span v-if="planStale" class="badge badge-warning badge-xs">已修改，需重新预演</span>
          </div>

          <template v-if="planItem">
            <ErrorNotice v-if="planItem.error" :error="planItem.error" title="条目校验失败" />
            <div v-if="planItem.warnings?.length" class="alert alert-warning alert-soft text-xs">
              <div>
                <div class="font-medium">警告</div>
                <ul class="list-disc pl-5">
                  <li v-for="(warning, index) in planItem.warnings" :key="`${warning.code}:${index}`">
                    {{ warningLabel(warning.code) }}：{{ warning.message }}
                    <span v-if="warning.details && Object.keys(warning.details).length" class="font-mono text-[10px] text-base-content/60">
                      {{ JSON.stringify(warning.details) }}
                    </span>
                  </li>
                </ul>
              </div>
            </div>

            <template v-if="draft">
              <div class="grid gap-x-6 gap-y-1 text-xs sm:grid-cols-2">
                <div class="contents">
                  <span class="text-base-content/60">资产类型 / 位置</span>
                  <span>{{ label(ASSET_CLASS_LABELS, draft.asset_class) }} · {{ draft.placement?.path ?? "/" }}</span>
                </div>
                <div class="contents">
                  <span class="text-base-content/60">源图</span>
                  <span>
                    {{ draft.technical_facts.source_width }}×{{ draft.technical_facts.source_height }} ·
                    {{ draft.technical_facts.mime }} · {{ formatBytes(draft.size_bytes) }}
                  </span>
                </div>
                <div class="contents">
                  <span class="text-base-content/60">透明像素</span>
                  <span>{{ draft.technical_facts.transparent_pixel_count }} / {{ draft.technical_facts.total_pixel_count }}</span>
                </div>
                <div class="contents">
                  <span class="text-base-content/60">文件引用</span>
                  <span>{{ draft.file_refs.map((ref) => `${ref.role}${ref.ordinal ? `#${ref.ordinal}` : ""}:${ref.name}`).join("、") }}</span>
                </div>
                <div class="contents">
                  <span class="text-base-content/60">帧结构摘要</span>
                  <span>{{ summaryText(draft.frame_structure_summary) }}</span>
                </div>
                <div class="contents">
                  <span class="text-base-content/60">SHA-256</span>
                  <span class="font-mono break-all">{{ draft.source_sha256 }}</span>
                </div>
              </div>

              <div
                v-if="timeline.length > 0"
                class="grid gap-3 lg:grid-cols-[minmax(0,20rem)_minmax(0,1fr)]"
              >
                <PlaybackStage
                  :previews="draft.draft_previews"
                  :position="activePosition"
                  :frame-key="activeKey"
                  :frame-label="activeLabel"
                  :playing="playing"
                />
                <div class="flex flex-col gap-2">
                  <div class="flex flex-wrap items-center gap-2 text-sm">
                    <span class="font-medium">播放预览</span>
                    <button type="button" class="btn btn-xs" @click="togglePlayback">{{ playing ? "暂停" : "播放" }}</button>
                    <button type="button" class="btn btn-ghost btn-xs" @click="resetPlayback">重置</button>
                    <Badge :text="loopPlayback ? '循环' : '单次'" :tone="loopPlayback ? 'info' : 'ghost'" />
                    <span class="text-xs tabular-nums">{{ formatDuration(elapsedDisplay) }} / {{ formatDuration(totalDurationMs) }}</span>
                    <span v-if="activeStep" class="text-xs">
                      当前第 {{ activeLabel }} 帧 · <span class="font-mono">{{ activeStep.frame_key }}</span>
                    </span>
                  </div>
                  <progress
                    class="progress progress-primary h-1.5 w-full"
                    :value="playbackProgressValue"
                    max="100"
                  ></progress>
                  <div class="flex flex-wrap gap-1">
                    <button
                      v-for="step in timeline"
                      :key="step.position"
                      type="button"
                      class="btn btn-xs"
                      :class="activeStep?.position === step.position ? 'btn-primary' : 'btn-ghost'"
                      :title="`${formatDuration(step.start_ms)} · ${step.frame_key}`"
                      @click="seekTo(step)"
                    >
                      {{ filmstripPreview?.frames[step.position]?.label ?? step.position + 1 }} · {{ step.frame_key }}
                    </button>
                  </div>
                  <div class="text-xs text-base-content/60">
                    槽位图、帧条与表格会同步高亮当前帧；舞台固定位置显示当前播放帧，点击帧按钮可定位。
                  </div>
                </div>
              </div>

              <div class="grid gap-3" :class="draft.draft_previews.length > 1 ? 'xl:grid-cols-2' : ''">
                <DraftPreviewPanel
                  v-for="preview in draft.draft_previews"
                  :key="preview.preview_id"
                  :preview="preview"
                  :active-key="activeKey"
                  :active-position="activePosition"
                />
              </div>
            </template>
          </template>

          <div class="flex flex-wrap items-center gap-2 border-t border-base-300 pt-2">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="!draft || planStale || committed || committing || planLoading"
              @click="commitImport"
            >
              <span v-if="committing" class="loading loading-spinner loading-xs"></span>
              {{ committed ? "已提交" : "提交导入" }}
            </button>
            <span v-if="!draft" class="text-xs text-base-content/60">预演成功后才有可提交的草稿。</span>
            <span v-else-if="committed" class="text-xs text-success">该草稿已提交；重新预演可创建新的草稿。</span>
            <span v-else-if="planStale" class="text-xs text-warning">请重新预演后再提交。</span>
          </div>
          <ErrorNotice v-if="commitError" :error="commitError" title="提交导入失败" />
        </template>

        <div v-if="jobId" class="rounded border border-base-300 p-3 text-sm">
          <div class="flex flex-wrap items-center gap-2">
            <span class="font-medium">导入任务</span>
            <span class="font-mono text-xs">{{ jobId }}</span>
            <Badge v-if="job" :text="label(JOB_STATUS_LABELS, job.status)" :tone="jobStatusTone(job.status)" />
            <span v-if="job" class="text-xs tabular-nums">{{ job.progress.completed }} / {{ job.progress.total }}</span>
            <button type="button" class="btn btn-ghost btn-xs" @click="openCurrentJob">在任务页打开</button>
            <button type="button" class="btn btn-ghost btn-xs" :disabled="jobLoading" @click="refreshCurrentJob">刷新</button>
          </div>
          <progress
            v-if="job"
            class="progress progress-primary mt-1 h-1.5"
            :value="job.progress.total > 0 ? Math.round((job.progress.completed / job.progress.total) * 100) : 0"
            max="100"
          ></progress>
          <ErrorNotice v-if="jobError" class="mt-2" :error="jobError" title="读取任务失败" compact />
          <div v-if="job?.error" class="mt-2">
            <ErrorNotice :error="job.error" title="任务级失败" compact />
          </div>
          <template v-if="job?.result?.import_commit">
            <div class="mt-2 text-xs">成功 {{ job.result.import_commit.success_count }}，失败 {{ job.result.import_commit.failure_count }}</div>
            <div class="mt-1 overflow-x-auto">
              <table class="table table-xs">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>来源</th>
                    <th>结果</th>
                    <th>资产</th>
                  </tr>
                </thead>
                <tbody>
                  <tr v-for="item in job.result.import_commit.items" :key="item.index">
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
        </div>
      </div>
    </section>
  </div>
</template>
