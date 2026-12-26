<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";

import {
  previewContentCrop,
  THUMBNAIL_LAZY_ROOT_MARGIN,
  thumbnailLoadMode,
} from "../../core/assets/thumbnail.ts";
import { isCapabilityMissing, normalizeError } from "../../core/transport.ts";
import type { ApiError, InlinePreview, PreviewManifest, PreviewRef } from "../../core/types/index.ts";
import { inlinePreviewImage, loadPreview } from "../../stores/previews.ts";

const props = defineProps<{
  previewRef?: PreviewRef;
  inline?: InlinePreview;
  alt?: string;
  /** Defer non-inline loads until the thumbnail scrolls near the viewport. */
  lazy?: boolean;
}>();

const rootEl = ref<HTMLDivElement | null>(null);
const src = ref<string | null>(null);
const manifest = ref<PreviewManifest | null>(null);
const error = ref<ApiError | null>(null);
const activated = ref(false);
let generation = 0;
let observer: IntersectionObserver | null = null;

const loadMode = computed(() =>
  thumbnailLoadMode({
    hasInline: Boolean(props.inline?.preview.preview_id),
    hasPreview: Boolean(props.previewRef?.preview_id),
    lazy: props.lazy === true,
    observerAvailable: typeof IntersectionObserver !== "undefined",
    activated: activated.value,
  }),
);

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

function disconnectObserver(): void {
  observer?.disconnect();
  observer = null;
}

function loadCommitted(preview: Pick<PreviewRef, "preview_id" | "max_size">): void {
  const current = ++generation;
  void loadPreview(preview).then(
    (loaded) => {
      if (current !== generation) return;
      src.value = loaded.url;
      manifest.value = loaded.manifest;
    },
    (caught) => {
      if (current === generation) error.value = normalizeError(caught);
    },
  );
}

function activate(): void {
  if (activated.value) return;
  activated.value = true;
  disconnectObserver();
  const previewRef = props.previewRef;
  if (previewRef?.preview_id) loadCommitted(previewRef);
}

function startObserving(): void {
  if (observer) return;
  const element = rootEl.value;
  if (!element) return;
  if (typeof IntersectionObserver === "undefined") {
    activate();
    return;
  }
  observer = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) activate();
    },
    { rootMargin: THUMBNAIL_LAZY_ROOT_MARGIN },
  );
  observer.observe(element);
}

watch(
  () =>
    [
      props.previewRef?.preview_id,
      props.previewRef?.max_size,
      props.inline?.preview.preview_id,
      props.lazy,
    ] as const,
  ([previewId, previewMaxSize, inlineId]) => {
    error.value = null;
    if (props.inline && inlineId) {
      generation += 1;
      disconnectObserver();
      activated.value = true;
      const inline = inlinePreviewImage(props.inline);
      src.value = inline.url;
      manifest.value = inline.manifest;
      return;
    }
    generation += 1;
    src.value = null;
    manifest.value = null;
    if (!previewId) {
      disconnectObserver();
      return;
    }
    const mode = thumbnailLoadMode({
      hasInline: false,
      hasPreview: true,
      lazy: props.lazy === true,
      observerAvailable: typeof IntersectionObserver !== "undefined",
      activated: activated.value,
    });
    if (mode === "observe") {
      startObserving();
      return;
    }
    disconnectObserver();
    activated.value = true;
    loadCommitted({ preview_id: previewId, max_size: previewMaxSize });
  },
  { immediate: true },
);

onMounted(() => {
  if (loadMode.value === "observe") startObserving();
});

onBeforeUnmount(() => {
  generation += 1;
  disconnectObserver();
});
</script>

<template>
  <div
    ref="rootEl"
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
    <div v-else-if="loadMode === 'observe'" class="h-full w-full bg-base-200/60" aria-hidden="true"></div>
    <span v-else class="loading loading-spinner loading-xs"></span>
  </div>
</template>
