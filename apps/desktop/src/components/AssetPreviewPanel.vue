<script setup lang="ts">
import { computed, ref, watch } from "vue";

import ErrorNotice from "./ErrorNotice.vue";
import { api } from "../core/api.ts";
import { formatDuration } from "../core/format.ts";
import { BACKGROUND_LABELS, PREVIEW_KIND_LABELS, label } from "../core/labels.ts";
import { normalizeError } from "../core/transport.ts";
import type {
  ApiError,
  AssetView,
  PreviewBackground,
  PreviewFrame,
  PreviewKind,
  PreviewManifest,
} from "../core/types/index.ts";
import { loadPreviewImage } from "../stores/previews.ts";

const props = defineProps<{ asset: AssetView }>();

const KINDS: readonly PreviewKind[] = ["contact_sheet", "filmstrip", "slot_overlay", "frame"];
const BACKGROUNDS: readonly PreviewBackground[] = ["checkerboard", "light", "dark"];

const kind = ref<PreviewKind>("contact_sheet");
const sequence = ref("");
const frameKey = ref("");
const background = ref<PreviewBackground>("checkerboard");
const columns = ref(4);
const image = ref<string | null>(null);
const manifest = ref<PreviewManifest | null>(null);
const error = ref<ApiError | null>(null);
const loading = ref(false);
let generation = 0;

const version = computed(() => props.asset.version);
const frames = computed(() => version.value.frame_map.frames);
const sequences = computed(() => version.value.sequences);
const usesSequence = computed(() => (kind.value === "contact_sheet" || kind.value === "filmstrip") && sequences.value.length > 0);
const usesColumns = computed(() => kind.value === "contact_sheet" || kind.value === "slot_overlay");

// A different asset needs different selectors; defaults follow its structure.
watch(
  () => props.asset.asset_id,
  () => {
    kind.value = version.value.frame_map.mode === "single" ? "frame" : "contact_sheet";
    sequence.value = version.value.default_sequence ?? sequences.value[0]?.name ?? "";
    frameKey.value = frames.value[0]?.key ?? "";
    columns.value = Math.min(4, Math.max(1, frames.value.length));
  },
  { immediate: true },
);

function params(): Record<string, unknown> {
  const request: Record<string, unknown> = {
    asset_id: props.asset.asset_id,
    version_id: props.asset.current_version_id,
    kind: kind.value,
    background: background.value,
  };
  if (usesSequence.value) request.sequence = sequence.value;
  if (kind.value === "frame") request.frame_key = frameKey.value;
  if (usesColumns.value) request.columns = columns.value;
  return request;
}

watch(
  [kind, sequence, frameKey, background, columns, () => props.asset.current_version_id],
  async () => {
    const current = ++generation;
    error.value = null;
    image.value = null;
    manifest.value = null;
    loading.value = true;
    try {
      const result = await api.previewsGet(params());
      if (current !== generation) return;
      manifest.value = result;
      const url = await loadPreviewImage({ preview_id: result.preview_id });
      if (current === generation) image.value = url;
    } catch (caught) {
      if (current === generation) error.value = normalizeError(caught);
    } finally {
      if (current === generation) loading.value = false;
    }
  },
  { immediate: true },
);

function rectText(frame: PreviewFrame): string {
  return `${frame.source_rect.x},${frame.source_rect.y} ${frame.source_rect.width}×${frame.source_rect.height}`;
}
</script>

<template>
  <div class="flex flex-col gap-2">
    <div class="flex flex-wrap items-center gap-2 text-xs">
      <label class="flex items-center gap-1 whitespace-nowrap">
        类型
        <select v-model="kind" class="select select-xs min-w-0 max-w-full">
          <option v-for="item in KINDS" :key="item" :value="item">{{ label(PREVIEW_KIND_LABELS, item) }}</option>
        </select>
      </label>
      <label v-if="usesSequence" class="flex items-center gap-1 whitespace-nowrap">
        序列
        <select v-model="sequence" class="select select-xs min-w-0 max-w-full">
          <option v-for="item in sequences" :key="item.name" :value="item.name">{{ item.name }}</option>
        </select>
      </label>
      <label v-if="kind === 'frame'" class="flex items-center gap-1 whitespace-nowrap">
        帧
        <select v-model="frameKey" class="select select-xs max-w-40">
          <option v-for="frame in frames" :key="frame.key" :value="frame.key">{{ frame.key }}</option>
        </select>
      </label>
      <label class="flex items-center gap-1 whitespace-nowrap">
        底色
        <select v-model="background" class="select select-xs min-w-0 max-w-full">
          <option v-for="item in BACKGROUNDS" :key="item" :value="item">{{ label(BACKGROUND_LABELS, item) }}</option>
        </select>
      </label>
      <label v-if="usesColumns" class="flex items-center gap-1 whitespace-nowrap">
        列数
        <input v-model.number="columns" type="number" min="1" max="16" class="input input-xs w-16" />
      </label>
      <span v-if="manifest" class="text-base-content/60">{{ manifest.width }}×{{ manifest.height }} · {{ manifest.frames.length }} 格</span>
    </div>

    <div class="flex min-h-40 items-center justify-center rounded border border-base-300 bg-base-200 p-1">
      <div v-if="loading" class="loading loading-spinner loading-sm"></div>
      <img v-else-if="image" :src="image" alt="预览" class="max-h-[28rem] max-w-full object-contain" />
      <div v-else-if="error" class="w-full">
        <ErrorNotice :error="error" compact />
      </div>
    </div>

    <div v-if="manifest" class="max-h-56 overflow-auto">
      <table class="table table-xs table-pin-header">
        <thead>
          <tr>
            <th>编号</th>
            <th>帧键</th>
            <th>空帧</th>
            <th>时间</th>
            <th>源矩形</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="frame in manifest.frames" :key="`${frame.index}:${frame.frame_key}`" :class="{ 'opacity-50': frame.empty }">
            <td>{{ frame.label }}</td>
            <td class="font-mono">{{ frame.frame_key }}</td>
            <td>{{ frame.empty ? "是" : "" }}</td>
            <td class="tabular-nums">{{ frame.time_ms === undefined ? "—" : formatDuration(frame.time_ms) }}</td>
            <td class="font-mono text-xs">{{ rectText(frame) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>
