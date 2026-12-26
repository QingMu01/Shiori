<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from "vue";

import ErrorNotice from "../ui/ErrorNotice.vue";
import { formatDuration } from "../../core/format.ts";
import { BACKGROUND_LABELS, PREVIEW_KIND_LABELS, label } from "../../core/labels.ts";
import { normalizeError } from "../../core/transport.ts";
import type { ApiError, PreviewFrame, PreviewManifest } from "../../core/types/index.ts";
import { loadPreviewImage } from "../../stores/previews.ts";

const props = defineProps<{
  preview: PreviewManifest;
  activeKey?: string | null;
  activePosition?: number | null;
  compact?: boolean;
}>();

const src = ref<string | null>(null);
const error = ref<ApiError | null>(null);
const loading = ref(false);
let generation = 0;

watch(
  () => props.preview.preview_id,
  async (previewId) => {
    const current = ++generation;
    error.value = null;
    src.value = null;
    loading.value = true;
    try {
      const url = await loadPreviewImage({ preview_id: previewId });
      if (current === generation) src.value = url;
    } catch (caught) {
      if (current === generation) error.value = normalizeError(caught);
    } finally {
      if (current === generation) loading.value = false;
    }
  },
  { immediate: true },
);

onBeforeUnmount(() => {
  generation += 1;
});

function isActive(frame: PreviewFrame): boolean {
  if (props.activeKey === null || props.activeKey === undefined) return false;
  if (
    props.preview.kind === "filmstrip" &&
    props.activePosition !== null &&
    props.activePosition !== undefined
  ) {
    return frame.index === props.activePosition;
  }
  return frame.frame_key === props.activeKey;
}

function rectText(frame: PreviewFrame): string {
  return `${frame.source_rect.x},${frame.source_rect.y} ${frame.source_rect.width}×${frame.source_rect.height}`;
}

function geometryText(frame: PreviewFrame): string {
  const parts: string[] = [];
  if (frame.rotated) parts.push("顺时针旋转 90°");
  if (frame.trim) {
    parts.push(
      `裁边 (${frame.trim.x},${frame.trim.y} ${frame.trim.width}×${frame.trim.height})`,
    );
  }
  if (frame.source_size) parts.push(`源尺寸 ${frame.source_size.width}×${frame.source_size.height}`);
  if (frame.pivot) parts.push(`pivot (${frame.pivot.x},${frame.pivot.y})`);
  if (frame.source_file && frame.source_file !== "primary") {
    parts.push(`${frame.source_file}#${frame.source_file_ordinal ?? 0}`);
  }
  return parts.join("；") || "—";
}
</script>

<template>
  <article class="flex flex-col gap-2 rounded border border-base-300 p-2">
    <div class="flex flex-wrap items-center gap-2 text-xs">
      <span class="font-medium">{{ label(PREVIEW_KIND_LABELS, preview.kind) }}</span>
      <span class="badge badge-ghost badge-xs">{{ label(BACKGROUND_LABELS, preview.background) }}</span>
      <span class="text-base-content/60">{{ preview.width }}×{{ preview.height }} · {{ preview.frames.length }} 格</span>
      <span v-if="preview.sequence" class="text-base-content/60">序列 {{ preview.sequence }}</span>
      <span
        v-if="!compact"
        class="font-mono text-[10px] text-base-content/40"
        :title="preview.preview_id"
      >
        {{ preview.preview_id.slice(0, 12) }}…
      </span>
    </div>

    <div
      class="flex items-center justify-center rounded border border-base-300 bg-base-200 p-1"
      :class="compact ? 'min-h-24' : 'min-h-32'"
    >
      <div v-if="loading" class="loading loading-spinner loading-sm"></div>
      <img
        v-else-if="src"
        :src="src"
        alt="草稿预览"
        class="max-w-full object-contain"
        :class="compact ? 'max-h-56' : 'max-h-[28rem]'"
      />
      <div v-else-if="error" class="w-full">
        <ErrorNotice :error="error" compact />
      </div>
      <div v-else class="text-xs text-base-content/50">暂无预览图</div>
    </div>

    <div v-if="!compact" class="max-h-64 overflow-auto">
      <table class="table table-xs table-pin-header">
        <thead>
          <tr>
            <th>编号</th>
            <th>帧键</th>
            <th>空帧</th>
            <th>时间</th>
            <th>源矩形</th>
            <th>旋转 / 裁边 / 源尺寸 / pivot</th>
            <th>像素摘要</th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="frame in preview.frames"
            :key="`${frame.index}:${frame.frame_key}`"
            :class="{ 'bg-primary/10': isActive(frame), 'opacity-50': frame.empty }"
          >
            <td class="font-medium">{{ frame.label }}</td>
            <td class="font-mono">{{ frame.frame_key }}</td>
            <td>{{ frame.empty ? "是" : "" }}</td>
            <td class="tabular-nums">{{ frame.time_ms === undefined ? "—" : formatDuration(frame.time_ms) }}</td>
            <td class="font-mono text-xs">{{ rectText(frame) }}</td>
            <td class="text-xs">{{ geometryText(frame) }}</td>
            <td class="max-w-48 font-mono text-[10px] break-all">{{ frame.pixel_sha256 }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </article>
</template>
