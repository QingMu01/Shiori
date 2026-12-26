<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from "vue";

import ErrorNotice from "./ErrorNotice.vue";
import { BACKGROUND_LABELS, PREVIEW_KIND_LABELS, label } from "../../core/labels.ts";
import {
  resolveStageFrame,
  stageDisplayScale,
  stageDisplaySize,
} from "../../core/assets/playbackStage.ts";
import { normalizeError } from "../../core/transport.ts";
import type { ApiError, PreviewManifest } from "../../core/types/index.ts";
import { loadPreviewImage } from "../../stores/previews.ts";

interface LoadedPreview {
  previewId: string;
  image: HTMLImageElement;
}

const STAGE_MAX_WIDTH = 280;
const STAGE_MAX_HEIGHT = 240;

const props = defineProps<{
  previews: PreviewManifest[];
  position: number | null;
  frameKey?: string | null;
  frameLabel?: string | number | null;
  playing?: boolean;
  compact?: boolean;
  /** Optional large-stage limits for the asset detail viewer. */
  maxWidth?: number;
  maxHeight?: number;
  /** Render only the stage surface without title/caption chrome. */
  bare?: boolean;
}>();

const canvas = ref<HTMLCanvasElement | null>(null);
const loaded = shallowRef<LoadedPreview | null>(null);
const loading = ref(false);
const error = ref<ApiError | null>(null);
let generation = 0;

const stageMaxWidth = computed(() =>
  props.maxWidth ?? (props.compact ? 240 : STAGE_MAX_WIDTH),
);
const stageMaxHeight = computed(() =>
  props.maxHeight ?? (props.compact ? 160 : STAGE_MAX_HEIGHT),
);

const resolved = computed(() =>
  resolveStageFrame(props.previews, props.position, props.frameKey),
);
const scene = computed(() => resolved.value?.scene ?? null);
const crop = computed(() => resolved.value?.crop ?? null);
const previewId = computed(() => scene.value?.preview.preview_id ?? null);
const hasFrame = computed(
  () =>
    crop.value !== null &&
    scene.value !== null &&
    loaded.value !== null &&
    loaded.value.previewId === scene.value.preview.preview_id &&
    error.value === null,
);
const canvasStyle = computed(() => {
  const currentScene = scene.value;
  const currentCrop = crop.value;
  if (!currentScene || !currentCrop) return {};
  const scale = stageDisplayScale(
    currentScene.preview.frames,
    stageMaxWidth.value,
    stageMaxHeight.value,
  );
  const display = stageDisplaySize(currentCrop.source, scale);
  return {
    width: `${display.width}px`,
    height: "auto",
    maxWidth: "100%",
    aspectRatio: `${currentCrop.source.width} / ${currentCrop.source.height}`,
  };
});

function decodeImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("预览图解码失败"));
    image.src = url;
  });
}

function draw(): void {
  const element = canvas.value;
  if (!element) return;
  const current = resolved.value;
  const currentLoaded = loaded.value;
  if (
    !current ||
    !currentLoaded ||
    currentLoaded.previewId !== current.scene.preview.preview_id
  ) {
    const context = element.getContext("2d");
    if (context) context.clearRect(0, 0, element.width, element.height);
    return;
  }
  const source = current.crop.source;
  const width = Math.max(1, Math.round(source.width));
  const height = Math.max(1, Math.round(source.height));
  if (element.width !== width) element.width = width;
  if (element.height !== height) element.height = height;
  const context = element.getContext("2d");
  if (!context) return;
  context.imageSmoothingEnabled = false;
  context.clearRect(0, 0, width, height);
  context.drawImage(
    currentLoaded.image,
    source.x,
    source.y,
    source.width,
    source.height,
    0,
    0,
    width,
    height,
  );
}

watch(
  previewId,
  async (id) => {
    const current = ++generation;
    error.value = null;
    loaded.value = null;
    if (id === null) {
      loading.value = false;
      return;
    }
    loading.value = true;
    try {
      const url = await loadPreviewImage({ preview_id: id });
      const image = await decodeImage(url);
      if (current !== generation) return;
      loaded.value = { previewId: id, image };
    } catch (caught) {
      if (current !== generation) return;
      error.value = normalizeError(caught);
    } finally {
      if (current === generation) loading.value = false;
    }
  },
  { immediate: true },
);

watch(
  [resolved, loaded],
  () => {
    draw();
  },
  { flush: "post" },
);

onBeforeUnmount(() => {
  generation += 1;
});
</script>

<template>
  <div v-if="bare" class="flex w-full items-center justify-center">
    <canvas
      ref="canvas"
      v-show="hasFrame"
      class="[image-rendering:pixelated]"
      :style="canvasStyle"
      aria-label="当前播放帧"
    ></canvas>
    <span v-if="loading" class="loading loading-spinner loading-sm"></span>
    <div v-else-if="error" class="w-full">
      <ErrorNotice :error="error" compact />
    </div>
    <div v-else-if="!scene" class="text-xs text-base-content/50">当前序列没有可显示的帧</div>
    <div v-else-if="!crop" class="text-xs text-base-content/50">当前帧缺少有效的预览矩形</div>
  </div>
  <div v-else class="flex flex-col gap-2 rounded border border-base-300 p-2">
    <div class="flex flex-wrap items-center gap-2 text-xs">
      <span class="font-medium">逐帧播放舞台</span>
      <span v-if="scene" class="text-base-content/60">
        当前第 {{ frameLabel ?? scene.frame.label }} 帧 ·
        <span class="font-mono">{{ scene.frame.frame_key }}</span>
        · {{ scene.frame.preview_rect.width }}×{{ scene.frame.preview_rect.height }}
      </span>
      <span v-if="scene?.frame.empty" class="badge badge-ghost badge-xs" title="空帧只显示底色，不绘制源像素">空帧</span>
      <span v-if="playing" class="badge badge-info badge-xs">播放中</span>
      <span v-if="scene" class="ml-auto text-[11px] text-base-content/50">
        {{ label(PREVIEW_KIND_LABELS, scene.preview.kind) }} · {{ label(BACKGROUND_LABELS, scene.preview.background) }}
      </span>
    </div>
    <div
      class="relative flex w-full items-center justify-center overflow-hidden rounded border border-base-300 bg-base-200 p-2"
      :class="compact ? 'h-44' : 'h-64'"
    >
      <canvas
        ref="canvas"
        v-show="hasFrame"
        class="[image-rendering:pixelated]"
        :style="canvasStyle"
        aria-label="当前播放帧"
      ></canvas>
      <span v-if="loading" class="loading loading-spinner loading-sm"></span>
      <div v-else-if="error" class="w-full">
        <ErrorNotice :error="error" compact />
      </div>
      <div v-else-if="!scene" class="text-xs text-base-content/50">当前序列没有可显示的帧</div>
      <div v-else-if="!crop" class="text-xs text-base-content/50">当前帧缺少有效的预览矩形</div>
    </div>
    <div v-if="!compact" class="text-[11px] text-base-content/60">
      舞台按当前帧的 preview_rect 从草稿预览图裁切；旋转、裁边与多文件合成已由预览图完成，空帧只显示底色；缩放仅用于展示并保持比例。
    </div>
  </div>
</template>
