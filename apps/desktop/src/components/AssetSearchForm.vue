<script setup lang="ts">
import { reactive } from "vue";

import { FIELD_LABELS } from "../core/labels.ts";
import { splitTags } from "../core/metadata.ts";
import type { CollectionView, SearchFilters } from "../core/types/index.ts";

defineProps<{ collections: CollectionView[] }>();

/** Emits the exact `assets.search` params; paging is handled by the parent. */
const emit = defineEmits<{ search: [params: Record<string, unknown>] }>();

const MISSING_FIELD_OPTIONS = [
  "title",
  "summary",
  "description",
  "category",
  "series",
  "applicable_scenes",
  "avoid_scenes",
  "notes",
  "tags",
  "relations",
  "collections",
];

const form = reactive({
  query: "",
  asset_class: "",
  tags: "",
  collection_ids: [] as string[],
  series: "",
  missing_fields: [] as string[],
  transparent: "",
  has_alpha_channel: "",
  frame_structure_mode: "",
  slot_count: "",
  playback_frame_count: "",
  fps: "",
  loop: "",
  cell_width: "",
  cell_height: "",
  width: "",
  height: "",
  limit: "24",
});

function numberOrOmit(text: string): number | undefined {
  const trimmed = text.trim();
  return trimmed === "" ? undefined : Number(trimmed);
}

function flagOrOmit(text: string): boolean | undefined {
  return text === "" ? undefined : text === "true";
}

/** Builds the structured filters; Core validates every value. */
function buildFilters(): SearchFilters {
  const filters: Record<string, unknown> = {};
  if (form.asset_class) filters.asset_class = form.asset_class;
  const tags = splitTags(form.tags);
  if (tags.length > 0) filters.tags = tags;
  if (form.collection_ids.length > 0) filters.collection_ids = [...form.collection_ids];
  if (form.series.trim()) filters.series = form.series.trim();
  if (form.missing_fields.length > 0) filters.missing_fields = [...form.missing_fields];
  const transparent = flagOrOmit(form.transparent);
  if (transparent !== undefined) filters.transparent = transparent;
  const alpha = flagOrOmit(form.has_alpha_channel);
  if (alpha !== undefined) filters.has_alpha_channel = alpha;
  if (form.frame_structure_mode) filters.frame_structure_mode = form.frame_structure_mode;
  const slotCount = numberOrOmit(form.slot_count);
  if (slotCount !== undefined) filters.slot_count = slotCount;
  const playback = numberOrOmit(form.playback_frame_count);
  if (playback !== undefined) filters.playback_frame_count = playback;
  const fps = numberOrOmit(form.fps);
  if (fps !== undefined) filters.fps = fps;
  const loop = flagOrOmit(form.loop);
  if (loop !== undefined) filters.loop = loop;
  const cellWidth = numberOrOmit(form.cell_width);
  const cellHeight = numberOrOmit(form.cell_height);
  if (cellWidth !== undefined && cellHeight !== undefined) filters.cell_size = { width: cellWidth, height: cellHeight };
  const width = numberOrOmit(form.width);
  if (width !== undefined) filters.width = width;
  const height = numberOrOmit(form.height);
  if (height !== undefined) filters.height = height;
  return filters as SearchFilters;
}

function buildParams(): Record<string, unknown> {
  const params: Record<string, unknown> = {
    filters: buildFilters(),
    limit: numberOrOmit(form.limit) ?? 24,
    preview: { kind: "contact_sheet", background: "checkerboard", columns: 4 },
  };
  if (form.query.trim()) params.query = form.query.trim();
  return params;
}

function submit(): void {
  emit("search", buildParams());
}

function reset(): void {
  Object.assign(form, {
    query: "",
    asset_class: "",
    tags: "",
    collection_ids: [],
    series: "",
    missing_fields: [],
    transparent: "",
    has_alpha_channel: "",
    frame_structure_mode: "",
    slot_count: "",
    playback_frame_count: "",
    fps: "",
    loop: "",
    cell_width: "",
    cell_height: "",
    width: "",
    height: "",
    limit: "24",
  });
}
</script>

<template>
  <form class="flex flex-col gap-2 text-sm" @submit.prevent="submit">
    <label class="form-control">
      <span class="mb-1 text-xs text-base-content/60">查询（可留空，仅按结构化条件检索）</span>
      <input v-model="form.query" class="input input-sm" placeholder="向上爆发 / 7帧 12fps 循环 / tag:受击" />
    </label>

    <div class="grid grid-cols-2 gap-2">
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">资产类型</span>
        <select v-model="form.asset_class" class="select select-sm">
          <option value="">不限</option>
          <option value="static_image">静态图</option>
          <option value="frame_sequence">帧序列</option>
        </select>
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">帧结构模式</span>
        <select v-model="form.frame_structure_mode" class="select select-sm">
          <option value="">不限</option>
          <option value="single">单图</option>
          <option value="grid">规则网格</option>
          <option value="explicit">显式帧</option>
          <option value="files">多文件</option>
        </select>
      </label>
    </div>

    <label class="form-control">
      <span class="mb-1 text-xs text-base-content/60">标签（逗号或换行分隔，需全部匹配）</span>
      <input v-model="form.tags" class="input input-sm" placeholder="受击, 灰白" />
    </label>
    <label class="form-control">
      <span class="mb-1 text-xs text-base-content/60">系列</span>
      <input v-model="form.series" class="input input-sm" />
    </label>
    <label class="form-control">
      <span class="mb-1 text-xs text-base-content/60">所属集合（可多选）</span>
      <select v-model="form.collection_ids" multiple class="select select-sm h-20 w-full">
        <option v-for="item in collections" :key="item.collection_id" :value="item.collection_id">
          {{ item.name }}（{{ item.member_count }}）
        </option>
      </select>
    </label>

    <fieldset class="form-control">
      <legend class="mb-1 text-xs text-base-content/60">缺失的权威字段（全部缺失才命中）</legend>
      <div class="grid grid-cols-2 gap-x-2">
        <label v-for="field in MISSING_FIELD_OPTIONS" :key="field" class="flex cursor-pointer items-center gap-1 text-xs">
          <input v-model="form.missing_fields" type="checkbox" :value="field" class="checkbox checkbox-xs" />
          {{ FIELD_LABELS[field] ?? field }}
        </label>
      </div>
    </fieldset>

    <div class="grid grid-cols-2 gap-2">
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">实际透明像素</span>
        <select v-model="form.transparent" class="select select-sm">
          <option value="">不限</option>
          <option value="true">有透明</option>
          <option value="false">不透明</option>
        </select>
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">含 Alpha 通道</span>
        <select v-model="form.has_alpha_channel" class="select select-sm">
          <option value="">不限</option>
          <option value="true">是</option>
          <option value="false">否</option>
        </select>
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">槽位数</span>
        <input v-model="form.slot_count" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">播放帧数</span>
        <input v-model="form.playback_frame_count" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">FPS</span>
        <input v-model="form.fps" class="input input-sm" inputmode="decimal" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">循环</span>
        <select v-model="form.loop" class="select select-sm">
          <option value="">不限</option>
          <option value="true">循环</option>
          <option value="false">单次</option>
        </select>
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">单帧宽</span>
        <input v-model="form.cell_width" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">单帧高</span>
        <input v-model="form.cell_height" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">源图宽</span>
        <input v-model="form.width" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">源图高</span>
        <input v-model="form.height" class="input input-sm" inputmode="numeric" />
      </label>
      <label class="form-control">
        <span class="mb-1 text-xs text-base-content/60">每页条数</span>
        <input v-model="form.limit" class="input input-sm" inputmode="numeric" />
      </label>
    </div>

    <div class="mt-1 flex gap-2">
      <button type="submit" class="btn btn-primary btn-sm flex-1">搜索</button>
      <button type="button" class="btn btn-ghost btn-sm" @click="reset">重置</button>
    </div>
  </form>
</template>
