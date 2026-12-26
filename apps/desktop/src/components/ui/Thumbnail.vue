<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";

import { isCapabilityMissing, normalizeError } from "../../core/transport.ts";
import { previewContentCrop } from "../../core/assets/thumbnail.ts";
import type { ApiError, InlinePreview, PreviewManifest, PreviewRef } from "../../core/types/index.ts";
import { inlinePreviewImage, loadPreview } from "../../stores/previews.ts";

const props = defineProps<{
  previewRef?: PreviewRef;
  inline?: InlinePreview;
  alt?: string;
}>();

const src = ref<string | null>(null);
const manifest = ref<PreviewManifest | null>(null);
const error = ref<ApiError | null>(null);
let generation = 0;

const crop = computed(() => (manifest.value ? previewContentCrop(manifest.value) : null));
const viewBox = computed(() => {
  const region = crop.value;
  return region ? `${region.x} ${region.y} ${region.width} ${region.height}` : "";
});

const placeholder = computed(() => {
  if (!error.value) return "";
  if (isCapabilityMissing(error.value)) return "当前 Core 尚未提供预览";
  const reason = error.value.details.reason;
  if (reason === "derived_paused") return "派生已暂停，预览未生成";
  if (error.value.code === "not_found") return "预览不可用";
  return "预览加载失败";
});

watch(
  () => [props.previewRef?.preview_id, props.inline?.preview.preview_id] as const,
  async ([previewId, inlineId]) => {
    const current = ++generation;
    error.value = null;
    if (props.inline && inlineId) {
      const inline = inlinePreviewImage(props.inline);
      src.value = inline.url;
      manifest.value = inline.manifest;
      return;
    }
    src.value = null;
    manifest.value = null;
    if (!previewId) return;
    try {
      const loaded = await loadPreview({ preview_id: previewId });
      if (current === generation) {
        src.value = loaded.url;
        manifest.value = loaded.manifest;
      }
    } catch (caught) {
      if (current === generation) error.value = normalizeError(caught);
    }
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  generation += 1;
});
</script>

<template>
  <div
    class="flex h-32 w-full items-center justify-center overflow-hidden rounded border border-base-300 bg-base-200/40"
  >
    <template v-if="src">
      <svg
        v-if="manifest && crop"
        class="h-full w-full"
        :viewBox="viewBox"
        preserveAspectRatio="xMidYMid meet"
        role="img"
        :aria-label="alt ?? ''"
      >
        <image
          :href="src"
          x="0"
          y="0"
          :width="manifest.width"
          :height="manifest.height"
          preserveAspectRatio="none"
        />
      </svg>
      <img v-else :src="src" :alt="alt ?? ''" class="max-h-full max-w-full object-contain" />
    </template>
    <div v-else-if="error" class="p-1 text-center text-[10px] text-base-content/60" :title="error.message">
      {{ placeholder }}
    </div>
    <span v-else class="loading loading-spinner loading-xs"></span>
  </div>
</template>
