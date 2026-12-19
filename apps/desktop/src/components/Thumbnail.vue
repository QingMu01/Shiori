<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from "vue";

import { isCapabilityMissing, normalizeError } from "../core/transport.ts";
import type { ApiError, InlinePreview, PreviewRef } from "../core/types.ts";
import { inlineDataUrl, loadPreviewImage } from "../stores/previews.ts";

const props = defineProps<{
  previewRef?: PreviewRef;
  inline?: InlinePreview;
  alt?: string;
}>();

const src = ref<string | null>(null);
const error = ref<ApiError | null>(null);
let generation = 0;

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
      src.value = inlineDataUrl(props.inline);
      return;
    }
    src.value = null;
    if (!previewId) return;
    try {
      const url = await loadPreviewImage({ preview_id: previewId });
      if (current === generation) src.value = url;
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
  <div class="checker flex h-24 w-full items-center justify-center overflow-hidden rounded border border-base-300">
    <img v-if="src" :src="src" :alt="alt ?? ''" class="max-h-full max-w-full object-contain" />
    <div v-else-if="error" class="p-1 text-center text-[10px] text-base-content/60" :title="error.message">
      {{ placeholder }}
    </div>
    <span v-else class="loading loading-spinner loading-xs"></span>
  </div>
</template>
