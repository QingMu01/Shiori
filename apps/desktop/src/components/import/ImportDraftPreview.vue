<script setup lang="ts">
import { computed, onBeforeUnmount, onDeactivated, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import DraftPreviewPanel from "./DraftPreviewPanel.vue";
import PlaybackStage from "../ui/PlaybackStage.vue";
import { formatBytes, formatDuration } from "../../core/format.ts";
import {
  playbackCursorAt,
  playbackTimeline,
  timelineDurationMs,
  type PlaybackStep,
} from "../../core/assets/frameStructure.ts";
import { playbackProgress } from "../../core/assets/playbackStage.ts";
import { ASSET_CLASS_LABELS, PREVIEW_KIND_LABELS, label } from "../../core/labels.ts";
import type { ImportDraftItem } from "../../core/types/index.ts";
import { summarizeFrameStructure } from "./importWizard.ts";

const { draft } = defineProps<{ draft: ImportDraftItem }>();

const defaultSequence = computed(() => {
  if (draft.sequences.length === 0) return null;
  const name = draft.frame_structure_summary.default_sequence;
  if (name) {
    const matched = draft.sequences.find((sequence) => sequence.name === name);
    if (matched) return matched;
  }
  return (
    draft.sequences.find((sequence) => sequence.name === "default") ??
    draft.sequences[0] ??
    null
  );
});

const timeline = computed<PlaybackStep[]>(() =>
  defaultSequence.value ? playbackTimeline(defaultSequence.value) : [],
);

const totalDurationMs = computed(() =>
  timeline.value.length > 0
    ? timelineDurationMs(timeline.value)
    : (draft.frame_structure_summary.total_duration_ms ?? 0),
);

const loopPlayback = computed(() => defaultSequence.value?.loop === true);
const elapsedMs = ref(0);
const playing = ref(false);
const activePreviewIndex = ref(0);
let raf: number | null = null;
let lastTimestamp = 0;

const cursor = computed(() => playbackCursorAt(timeline.value, elapsedMs.value, loopPlayback.value));
const activeStep = computed(() => cursor.value.step);
const activeKey = computed(() => activeStep.value?.frame_key ?? null);
const activePosition = computed(() => activeStep.value?.position ?? null);
const filmstripPreview = computed(
  () => draft.draft_previews.find((preview) => preview.kind === "filmstrip") ?? null,
);
const selectedPreview = computed(
  () => draft.draft_previews[activePreviewIndex.value] ?? draft.draft_previews[0] ?? null,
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

watch(
  [
    () => draft.draft_previews.map((preview) => preview.preview_id).join(","),
    () => defaultSequence.value?.name ?? "",
  ],
  () => {
    activePreviewIndex.value = 0;
    resetPlayback();
  },
);

onDeactivated(() => {
  stopPlayback();
});

onBeforeUnmount(() => {
  stopPlayback();
});
</script>

<template>
  <div class="flex flex-col gap-2">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-base-content/60">
      <span>{{ label(ASSET_CLASS_LABELS, draft.asset_class) }} · {{ draft.placement?.path ?? "/" }}</span>
      <span v-if="draft.technical_facts.source_width > 0">
        {{ draft.technical_facts.source_width }}×{{ draft.technical_facts.source_height }} ·
        {{ draft.technical_facts.mime }} · {{ formatBytes(draft.size_bytes) }}
      </span>
      <span v-else>{{ draft.technical_facts.mime }} · {{ formatBytes(draft.size_bytes) }}</span>
      <span v-if="timeline.length > 0" class="min-w-0 truncate">
        {{ summarizeFrameStructure(draft.frame_structure_summary) }}
      </span>
    </div>

    <div v-if="timeline.length > 0" class="flex flex-col gap-2">
      <PlaybackStage
        :previews="draft.draft_previews"
        :position="activePosition"
        :frame-key="activeKey"
        :frame-label="activeLabel"
        :playing="playing"
        compact
      />
      <div class="flex flex-wrap items-center gap-1.5 text-xs">
        <span class="font-medium">播放预览</span>
        <button type="button" class="btn btn-xs h-6 min-h-0 px-2" @click="togglePlayback">
          {{ playing ? "暂停" : "播放" }}
        </button>
        <button type="button" class="btn btn-ghost btn-xs h-6 min-h-0 px-2" @click="resetPlayback">
          重置
        </button>
        <Badge :text="loopPlayback ? '循环' : '单次'" :tone="loopPlayback ? 'info' : 'ghost'" />
        <span class="text-xs tabular-nums">
          {{ formatDuration(elapsedDisplay) }} / {{ formatDuration(totalDurationMs) }}
        </span>
        <span v-if="activeStep" class="text-xs">
          第 {{ activeLabel }} 帧 · <span class="font-mono">{{ activeStep.frame_key }}</span>
        </span>
      </div>
      <progress
        class="progress progress-primary h-1.5 w-full"
        :value="playbackProgressValue"
        max="100"
      ></progress>
      <div class="flex max-h-16 flex-wrap gap-1 overflow-auto">
        <button
          v-for="step in timeline"
          :key="step.position"
          type="button"
          class="btn btn-xs h-6 min-h-0 px-1.5 text-[11px]"
          :class="activeStep?.position === step.position ? 'btn-primary' : 'btn-ghost'"
          :title="`${formatDuration(step.start_ms)} · ${step.frame_key}`"
          @click="seekTo(step)"
        >
          {{ filmstripPreview?.frames[step.position]?.label ?? step.position + 1 }} · {{ step.frame_key }}
        </button>
      </div>
    </div>

    <div v-if="draft.draft_previews.length > 0" class="flex flex-col gap-1.5">
      <div v-if="draft.draft_previews.length > 1" class="flex flex-wrap gap-1">
        <button
          v-for="(preview, index) in draft.draft_previews"
          :key="preview.preview_id"
          type="button"
          class="btn btn-xs h-6 min-h-0 px-2 text-[11px]"
          :class="activePreviewIndex === index ? 'btn-primary' : 'btn-ghost'"
          @click="activePreviewIndex = index"
        >
          {{ label(PREVIEW_KIND_LABELS, preview.kind) }} · {{ preview.frames.length }}
        </button>
      </div>
      <DraftPreviewPanel
        v-if="selectedPreview"
        :preview="selectedPreview"
        :active-key="activeKey"
        :active-position="activePosition"
        compact
      />
    </div>
    <div v-else class="text-xs text-base-content/60">
      {{ timeline.length > 0 ? "没有生成草稿预览。" : "该素材类型由 Core 按格式解析入库，不生成帧预览。" }}
    </div>

    <details class="text-xs">
      <summary class="cursor-pointer text-base-content/60">素材信息与校验</summary>
      <div class="mt-2 grid gap-x-6 gap-y-1 sm:grid-cols-2">
        <div class="contents">
          <span class="text-base-content/60">透明像素</span>
          <span>
            {{ draft.technical_facts.transparent_pixel_count }} /
            {{ draft.technical_facts.total_pixel_count }}
          </span>
        </div>
        <div class="contents">
          <span class="text-base-content/60">文件引用</span>
          <span>
            {{
              draft.file_refs
                .map((ref) => `${ref.role}${ref.ordinal ? `#${ref.ordinal}` : ""}:${ref.name}`)
                .join("、")
            }}
          </span>
        </div>
        <div class="contents sm:col-span-2">
          <span class="text-base-content/60">SHA-256</span>
          <span class="font-mono break-all">{{ draft.source_sha256 }}</span>
        </div>
      </div>
    </details>
  </div>
</template>
