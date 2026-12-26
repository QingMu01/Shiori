<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import PlaybackStage from "../ui/PlaybackStage.vue";
import { api } from "../../core/api.ts";
import { sequenceTimingText } from "../../core/assets/assetFacts.ts";
import { formatDuration } from "../../core/format.ts";
import {
  playbackCursorAt,
  playbackTimeline,
  timelineDurationMs,
  type PlaybackStep,
} from "../../core/assets/frameStructure.ts";
import { BACKGROUND_LABELS, label } from "../../core/labels.ts";
import { normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  AssetView,
  PreviewBackground,
  PreviewFrame,
  PreviewManifest,
} from "../../core/types/index.ts";
import { loadPreviewImage } from "../../stores/previews.ts";

const props = defineProps<{ asset: AssetView }>();

const BACKGROUNDS: readonly PreviewBackground[] = ["checkerboard", "light", "dark"];
const STAGE_MAX_WIDTH = 540;
const STAGE_MAX_HEIGHT = 320;

const version = computed(() => props.asset.version);
const frames = computed(() => version.value.frame_map.frames);
const sequences = computed(() => version.value.sequences);
const isFrameAsset = computed(
  () => frames.value.length > 0 && (version.value.frame_map.mode as string) !== "none",
);
const isSingleFrame = computed(() => isFrameAsset.value && frames.value.length <= 1);
const multiFrame = computed(() => frames.value.length > 1);

const selectedSequenceName = ref<string | null>(null);
const activeSequence = computed(() => {
  const list = sequences.value;
  if (list.length === 0) return null;
  return (
    list.find((sequence) => sequence.name === selectedSequenceName.value) ??
    list.find((sequence) => sequence.name === version.value.default_sequence) ??
    list[0] ??
    null
  );
});
const sequenceSelection = computed({
  get: () => activeSequence.value?.name ?? "",
  set: (name: string) => {
    selectedSequenceName.value = name || null;
  },
});

const timeline = computed<PlaybackStep[]>(() =>
  activeSequence.value ? playbackTimeline(activeSequence.value) : [],
);
const totalDurationMs = computed(() =>
  timeline.value.length > 0 ? timelineDurationMs(timeline.value) : 0,
);
const loopPlayback = computed(() => activeSequence.value?.loop === true);

const background = ref<PreviewBackground>("checkerboard");
const elapsedMs = ref(0);
const playing = ref(false);
const manualFrameKey = ref<string | null>(null);
let raf: number | null = null;
let lastTimestamp = 0;

const cursor = computed(() =>
  playbackCursorAt(timeline.value, elapsedMs.value, loopPlayback.value),
);
const activeStep = computed(() => cursor.value.step);
const activePosition = computed(() =>
  manualFrameKey.value !== null ? null : (activeStep.value?.position ?? null),
);
const activeFrameKey = computed(
  () => manualFrameKey.value ?? activeStep.value?.frame_key ?? frames.value[0]?.key ?? null,
);
const elapsedDisplay = computed(() => {
  const total = totalDurationMs.value;
  if (total <= 0) return 0;
  return loopPlayback.value ? elapsedMs.value % total : Math.min(elapsedMs.value, total);
});
const activeFrameText = computed(() => {
  const key = activeFrameKey.value;
  if (!key) return "";
  const frame = frames.value.find((item) => item.key === key);
  const slot = frame ? `槽位 ${frame.index + 1}` : "槽位";
  if (manualFrameKey.value !== null || !activeStep.value || timeline.value.length === 0) {
    return `${slot} · ${key}`;
  }
  return `第 ${activeStep.value.position + 1} / ${timeline.value.length} 帧 · ${key}`;
});

const previewError = ref<ApiError | null>(null);
const previewLoading = ref(false);
const filmstrip = ref<PreviewManifest | null>(null);
const slotOverlay = ref<PreviewManifest | null>(null);
const slotOverlayImage = ref<string | null>(null);
const singlePreview = ref<PreviewManifest | null>(null);
let previewGeneration = 0;

const stagePreviews = computed<PreviewManifest[]>(() => {
  if (!isFrameAsset.value) return [];
  if (isSingleFrame.value) return singlePreview.value ? [singlePreview.value] : [];
  const out: PreviewManifest[] = [];
  if (filmstrip.value) out.push(filmstrip.value);
  if (slotOverlay.value) out.push(slotOverlay.value);
  return out;
});
const stripFrames = computed<PreviewFrame[]>(() => slotOverlay.value?.frames ?? []);

function stopPlayback(): void {
  playing.value = false;
  if (raf !== null) {
    window.cancelAnimationFrame(raf);
    raf = null;
  }
  lastTimestamp = 0;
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
  manualFrameKey.value = null;
  if (!loopPlayback.value && elapsedMs.value >= totalDurationMs.value) elapsedMs.value = 0;
  playing.value = true;
  lastTimestamp = 0;
  raf = window.requestAnimationFrame(tick);
}

function seekElapsed(value: number): void {
  stopPlayback();
  manualFrameKey.value = null;
  elapsedMs.value = Math.max(0, Math.min(totalDurationMs.value, value));
}

function onScrub(event: Event): void {
  const target = event.target as HTMLInputElement | null;
  if (!target) return;
  seekElapsed(Number(target.value));
}

function stepFrame(delta: number): void {
  if (timeline.value.length > 0) {
    stopPlayback();
    manualFrameKey.value = null;
    const current = activeStep.value?.position ?? 0;
    const next = (current + delta + timeline.value.length) % timeline.value.length;
    elapsedMs.value = timeline.value[next]?.start_ms ?? 0;
    return;
  }
  if (frames.value.length === 0) return;
  stopPlayback();
  const currentIndex = Math.max(
    0,
    frames.value.findIndex((frame) => frame.key === activeFrameKey.value),
  );
  const next = (currentIndex + delta + frames.value.length) % frames.value.length;
  manualFrameKey.value = frames.value[next]?.key ?? null;
}

function selectFrame(frameKey: string): void {
  stopPlayback();
  const position = timeline.value.findIndex((step) => step.frame_key === frameKey);
  if (position >= 0) {
    manualFrameKey.value = null;
    elapsedMs.value = timeline.value[position]?.start_ms ?? 0;
    return;
  }
  manualFrameKey.value = frameKey;
}

function frameViewBox(frame: PreviewFrame): string {
  const rect = frame.preview_rect;
  return `${rect.x} ${rect.y} ${rect.width} ${rect.height}`;
}

async function loadPreviews(): Promise<void> {
  const current = ++previewGeneration;
  previewError.value = null;
  if (!isFrameAsset.value) {
    previewLoading.value = false;
    singlePreview.value = null;
    filmstrip.value = null;
    slotOverlay.value = null;
    slotOverlayImage.value = null;
    return;
  }
  previewLoading.value = true;
  const assetId = props.asset.asset_id;
  const versionId = props.asset.current_version_id;
  const selectedBackground = background.value;
  try {
    if (isSingleFrame.value) {
      const frame = frames.value[0];
      const manifest = await api.previewsGet({
        asset_id: assetId,
        version_id: versionId,
        kind: "frame",
        frame_key: frame.key,
        background: selectedBackground,
      });
      if (current !== previewGeneration) return;
      singlePreview.value = manifest;
      filmstrip.value = null;
      slotOverlay.value = null;
      slotOverlayImage.value = null;
      return;
    }
    const grid = version.value.frame_map.grid;
    const columns = grid?.columns ?? Math.min(4, Math.max(1, frames.value.length));
    const sequence = activeSequence.value;
    const overlayPromise = api.previewsGet({
      asset_id: assetId,
      version_id: versionId,
      kind: "slot_overlay",
      background: selectedBackground,
      columns,
    });
    const filmstripPromise = sequence
      ? api.previewsGet({
          asset_id: assetId,
          version_id: versionId,
          kind: "filmstrip",
          sequence: sequence.name,
          background: selectedBackground,
        })
      : Promise.resolve(null);
    const [overlayResult, filmstripResult] = await Promise.allSettled([
      overlayPromise,
      filmstripPromise,
    ]);
    if (current !== previewGeneration) return;
    const overlay = overlayResult.status === "fulfilled" ? overlayResult.value : null;
    filmstrip.value = filmstripResult.status === "fulfilled" ? filmstripResult.value : null;
    slotOverlay.value = overlay;
    singlePreview.value = null;
    if (!overlay) {
      const error =
        overlayResult.status === "rejected"
          ? normalizeError(overlayResult.reason)
          : normalizeError(new Error("无法生成槽位预览"));
      if (!filmstrip.value) {
        previewError.value = error;
        return;
      }
      slotOverlayImage.value = null;
      return;
    }
    const url = await loadPreviewImage({ preview_id: overlay.preview_id });
    if (current === previewGeneration) slotOverlayImage.value = url;
  } catch (caught) {
    if (current !== previewGeneration) return;
    previewError.value = normalizeError(caught);
  } finally {
    if (current === previewGeneration) previewLoading.value = false;
  }
}

watch(
  () =>
    [
      props.asset.asset_id,
      props.asset.current_version_id,
      activeSequence.value?.name ?? "",
      background.value,
    ] as const,
  () => {
    stopPlayback();
    elapsedMs.value = 0;
    manualFrameKey.value = null;
    filmstrip.value = null;
    slotOverlay.value = null;
    slotOverlayImage.value = null;
    singlePreview.value = null;
    void loadPreviews();
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  previewGeneration += 1;
  stopPlayback();
});
</script>

<template>
  <div class="flex min-w-0 flex-col gap-3">
    <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-base-content/60">
      <span v-if="isFrameAsset">
        {{ isSingleFrame ? "单帧预览" : "逐帧预览" }} · {{ frames.length }} 槽
      </span>
      <span v-if="activeSequence">序列 {{ activeSequence.name }} · {{ sequenceTimingText(activeSequence) }}</span>
      <label v-if="sequences.length > 1" class="ml-auto flex items-center gap-1 whitespace-nowrap">
        序列
        <select v-model="sequenceSelection" class="select select-xs h-7 min-w-0 max-w-full">
          <option v-for="sequence in sequences" :key="sequence.name" :value="sequence.name">
            {{ sequence.name }}（{{ sequence.frames.length }} 帧）
          </option>
        </select>
      </label>
      <label
        class="flex items-center gap-1 whitespace-nowrap"
        :class="sequences.length > 1 ? '' : 'ml-auto'"
      >
        底色
        <select v-model="background" class="select select-xs h-7 min-w-0 max-w-full">
          <option v-for="item in BACKGROUNDS" :key="item" :value="item">
            {{ label(BACKGROUND_LABELS, item) }}
          </option>
        </select>
      </label>
    </div>

    <template v-if="!isFrameAsset">
      <div
        class="flex min-h-72 flex-col items-center justify-center gap-2 rounded-box border border-base-300 bg-base-200/30 p-6 text-center"
      >
        <div class="text-sm font-medium text-base-content/80">该资产没有帧预览</div>
        <p class="max-w-md text-xs text-base-content/60">
          当前资产类别不包含栅格帧结构；资产数据面板会展示尺寸、文件、播放序列与网格等可用信息。
        </p>
      </div>
    </template>
    <template v-else>
      <div
        class="flex min-h-72 w-full items-center justify-center overflow-hidden rounded-box border border-base-300 bg-base-200/40 p-2"
      >
        <span v-if="previewLoading && stagePreviews.length === 0" class="loading loading-spinner loading-sm"></span>
        <ErrorNotice
          v-else-if="previewError && stagePreviews.length === 0"
          :error="previewError"
          compact
          class="w-full"
        />
        <PlaybackStage
          v-else-if="stagePreviews.length > 0"
          bare
          :previews="stagePreviews"
          :position="activePosition"
          :frame-key="activeFrameKey"
          :playing="playing"
          :max-width="STAGE_MAX_WIDTH"
          :max-height="STAGE_MAX_HEIGHT"
        />
        <div v-else class="text-xs text-base-content/50">暂无可用预览</div>
      </div>

      <div v-if="multiFrame" class="flex flex-col gap-2 rounded-box border border-base-300 bg-base-100 p-2.5">
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="btn btn-primary btn-sm"
            :disabled="timeline.length === 0 || totalDurationMs <= 0"
            :title="timeline.length === 0 ? '该资产没有可播放的序列计时' : undefined"
            @click="togglePlayback"
          >
            {{ playing ? "暂停" : "播放" }}
          </button>
          <button type="button" class="btn btn-ghost btn-sm" title="上一帧" @click="stepFrame(-1)">上一帧</button>
          <button type="button" class="btn btn-ghost btn-sm" title="下一帧" @click="stepFrame(1)">下一帧</button>
          <Badge
            v-if="activeSequence"
            :text="loopPlayback ? '循环' : '单次'"
            :tone="loopPlayback ? 'info' : 'ghost'"
          />
          <span class="min-w-0 truncate text-xs font-medium">{{ activeFrameText }}</span>
          <span class="ml-auto text-xs tabular-nums text-base-content/70">
            {{ formatDuration(elapsedDisplay) }} / {{ formatDuration(totalDurationMs) }}
          </span>
        </div>

        <input
          v-if="timeline.length > 0"
          type="range"
          class="range range-primary range-xs w-full"
          min="0"
          :max="totalDurationMs"
          step="1"
          :value="elapsedDisplay"
          aria-label="播放进度"
          @input="onScrub"
        />

        <div class="flex flex-col gap-1">
          <div class="flex items-center justify-between gap-2 text-[11px] text-base-content/60">
            <span>帧列表 · 点击跳转</span>
            <span>{{ frames.length }} 槽</span>
          </div>
          <div class="flex gap-1.5 overflow-x-auto pb-1">
            <template v-if="slotOverlay && slotOverlayImage">
              <button
                v-for="frame in stripFrames"
                :key="`${frame.index}:${frame.frame_key}`"
                type="button"
                class="flex w-16 shrink-0 flex-col items-center gap-0.5 rounded border p-1 text-[10px] transition-colors"
                :class="[
                  frame.frame_key === activeFrameKey
                    ? 'border-primary bg-primary/10 text-primary'
                    : 'border-base-300 bg-base-100 hover:border-primary/60',
                  frame.empty ? 'opacity-60' : '',
                ]"
                :aria-pressed="frame.frame_key === activeFrameKey"
                :title="`帧 ${frame.label} · ${frame.frame_key} · ${frame.preview_rect.width}×${frame.preview_rect.height}${frame.empty ? ' · 空帧' : ''}`"
                @click="selectFrame(frame.frame_key)"
              >
                <span class="flex h-11 w-full items-center justify-center overflow-hidden rounded bg-base-200/60">
                  <svg
                    class="h-full w-full"
                    :viewBox="frameViewBox(frame)"
                    preserveAspectRatio="xMidYMid meet"
                    role="img"
                    :aria-label="`帧 ${frame.label} ${frame.frame_key}`"
                  >
                    <image
                      :href="slotOverlayImage"
                      x="0"
                      y="0"
                      :width="slotOverlay.width"
                      :height="slotOverlay.height"
                      preserveAspectRatio="none"
                    />
                  </svg>
                </span>
                <span class="max-w-full truncate">{{ frame.label }} · {{ frame.frame_key }}</span>
              </button>
            </template>
            <template v-else>
              <button
                v-for="frame in frames"
                :key="frame.key"
                type="button"
                class="btn btn-xs h-7 min-h-0 shrink-0 px-2 text-[10px]"
                :class="frame.key === activeFrameKey ? 'btn-primary' : 'btn-ghost'"
                :aria-pressed="frame.key === activeFrameKey"
                @click="selectFrame(frame.key)"
              >
                {{ frame.index + 1 }} · {{ frame.key }}
              </button>
            </template>
          </div>
        </div>
      </div>
    </template>
  </div>
</template>
