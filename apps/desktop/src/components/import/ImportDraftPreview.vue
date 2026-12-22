<script setup lang="ts">
import { computed, onBeforeUnmount, onDeactivated, ref, watch } from "vue";

import Badge from "../Badge.vue";
import DraftPreviewPanel from "../DraftPreviewPanel.vue";
import PlaybackStage from "../PlaybackStage.vue";
import { formatBytes, formatDuration } from "../../core/format.ts";
import {
  playbackCursorAt,
  playbackTimeline,
  timelineDurationMs,
  type PlaybackStep,
} from "../../core/frameStructure.ts";
import { playbackProgress } from "../../core/playbackStage.ts";
import { ASSET_CLASS_LABELS, label } from "../../core/labels.ts";
import type { ImportDraftItem } from "../../core/types.ts";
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
let raf: number | null = null;
let lastTimestamp = 0;

const cursor = computed(() => playbackCursorAt(timeline.value, elapsedMs.value, loopPlayback.value));
const activeStep = computed(() => cursor.value.step);
const activeKey = computed(() => activeStep.value?.frame_key ?? null);
const activePosition = computed(() => activeStep.value?.position ?? null);
const filmstripPreview = computed(
  () => draft.draft_previews.find((preview) => preview.kind === "filmstrip") ?? null,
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
  [() => draft.draft_previews[0]?.preview_id ?? "", () => defaultSequence.value?.name ?? ""],
  () => {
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
  <div class="flex flex-col gap-3">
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
        <span>
          {{
            draft.file_refs
              .map((ref) => `${ref.role}${ref.ordinal ? `#${ref.ordinal}` : ""}:${ref.name}`)
              .join("、")
          }}
        </span>
      </div>
      <div class="contents">
        <span class="text-base-content/60">帧结构摘要</span>
        <span>{{ summarizeFrameStructure(draft.frame_structure_summary) }}</span>
      </div>
    </div>

    <details class="text-xs">
      <summary class="cursor-pointer text-base-content/60">校验信息</summary>
      <div class="mt-1 font-mono break-all">{{ draft.source_sha256 }}</div>
    </details>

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
          <button type="button" class="btn btn-xs" @click="togglePlayback">
            {{ playing ? "暂停" : "播放" }}
          </button>
          <button type="button" class="btn btn-ghost btn-xs" @click="resetPlayback">重置</button>
          <Badge :text="loopPlayback ? '循环' : '单次'" :tone="loopPlayback ? 'info' : 'ghost'" />
          <span class="text-xs tabular-nums">
            {{ formatDuration(elapsedDisplay) }} / {{ formatDuration(totalDurationMs) }}
          </span>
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

    <div
      v-if="draft.draft_previews.length > 0"
      class="grid gap-3"
      :class="draft.draft_previews.length > 1 ? 'xl:grid-cols-2' : ''"
    >
      <DraftPreviewPanel
        v-for="preview in draft.draft_previews"
        :key="preview.preview_id"
        :preview="preview"
        :active-key="activeKey"
        :active-position="activePosition"
      />
    </div>
    <div v-else class="text-xs text-base-content/60">没有生成草稿预览。</div>
  </div>
</template>
