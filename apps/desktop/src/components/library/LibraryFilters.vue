<script setup lang="ts">
import { computed, reactive } from "vue";

import { FIELD_LABELS } from "../../core/labels.ts";
import { splitTags } from "../../core/assets/metadata.ts";
import type { CollectionView, SearchFilters } from "../../core/types/index.ts";

const props = withDefaults(
  defineProps<{
    collections: CollectionView[];
    tags?: string[];
    series?: string[];
    categories?: string[];
    loading?: boolean;
  }>(),
  { tags: () => [], series: () => [], categories: () => [], loading: false },
);

/** Emits the exact `assets.search` params; paging and previews are handled by the parent. */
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
  category: "",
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
});

const activeFilterCount = computed(() => {
  let count = 0;
  if (form.asset_class) count += 1;
  if (form.tags.trim()) count += 1;
  if (form.series.trim()) count += 1;
  if (form.category.trim()) count += 1;
  if (form.collection_ids.length > 0) count += 1;
  if (form.frame_structure_mode) count += 1;
  if (form.missing_fields.length > 0) count += 1;
  if (form.transparent) count += 1;
  if (form.has_alpha_channel) count += 1;
  if (form.slot_count.trim()) count += 1;
  if (form.playback_frame_count.trim()) count += 1;
  if (form.fps.trim()) count += 1;
  if (form.loop) count += 1;
  if (form.cell_width.trim() || form.cell_height.trim()) count += 1;
  if (form.width.trim()) count += 1;
  if (form.height.trim()) count += 1;
  return count;
});

function numberOrOmit(text: string): number | undefined {
  const trimmed = text.trim();
  if (trimmed === "") return undefined;
  const value = Number(trimmed);
  return Number.isFinite(value) ? value : undefined;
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
  if (form.category.trim()) filters.category = form.category.trim();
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
  if (cellWidth !== undefined && cellHeight !== undefined) {
    filters.cell_size = { width: cellWidth, height: cellHeight };
  }
  const width = numberOrOmit(form.width);
  if (width !== undefined) filters.width = width;
  const height = numberOrOmit(form.height);
  if (height !== undefined) filters.height = height;
  return filters as SearchFilters;
}

function buildParams(): Record<string, unknown> {
  const params: Record<string, unknown> = {
    filters: buildFilters(),
    limit: 24,
    preview: { kind: "contact_sheet", background: "checkerboard", columns: 4, max_size: 256 },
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
    category: "",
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
  });
  submit();
}
</script>

<template>
  <form class="flex min-w-0 flex-col gap-2.5 text-sm" @submit.prevent="submit">
    <div class="flex min-w-0 items-center gap-2">
      <input
        v-model="form.query"
        class="input input-sm min-w-0 flex-1"
        placeholder="搜索素材，例如：向上爆发 / 7帧 12fps 循环 / tag:受击"
        aria-label="搜索素材"
      />
      <button type="submit" class="btn btn-primary btn-sm shrink-0" :disabled="props.loading">
        <span v-if="props.loading" class="loading loading-spinner loading-xs"></span>
        搜索
      </button>
    </div>

    <details class="rounded-box border border-base-300 bg-base-200/30 p-2">
      <summary class="cursor-pointer text-xs font-medium text-base-content/80">
        筛选条件{{ activeFilterCount > 0 ? `（已选 ${activeFilterCount} 项）` : "" }}
      </summary>

      <div class="mt-2.5 grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">资产类型</span>
          <select v-model="form.asset_class" class="select select-sm w-full">
            <option value="">不限</option>
            <option value="static_image">静态图</option>
            <option value="frame_sequence">帧序列</option>
          </select>
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">帧结构模式</span>
          <select v-model="form.frame_structure_mode" class="select select-sm w-full">
            <option value="">不限</option>
            <option value="single">单图</option>
            <option value="grid">规则网格</option>
            <option value="explicit">显式帧</option>
            <option value="files">多文件</option>
          </select>
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">标签（逗号或换行分隔，需全部匹配）</span>
          <input v-model="form.tags" class="input input-sm w-full" list="library-tag-options" placeholder="受击, 灰白" />
          <datalist id="library-tag-options">
            <option v-for="tag in props.tags" :key="tag" :value="tag" />
          </datalist>
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">系列</span>
          <input v-model="form.series" class="input input-sm w-full" list="library-series-options" placeholder="系列名称" />
          <datalist id="library-series-options">
            <option v-for="item in props.series" :key="item" :value="item" />
          </datalist>
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">分类</span>
          <input v-model="form.category" class="input input-sm w-full" list="library-category-options" placeholder="分类名称" />
          <datalist id="library-category-options">
            <option v-for="item in props.categories" :key="item" :value="item" />
          </datalist>
        </label>
        <label class="form-control sm:col-span-2 xl:col-span-2">
          <span class="mb-1 text-xs text-base-content/60">所属集合（可多选，需属于全部所选集合）</span>
          <select v-model="form.collection_ids" multiple class="select select-sm h-20 w-full">
            <option v-for="item in props.collections" :key="item.collection_id" :value="item.collection_id">
              {{ item.name }}（{{ item.member_count }}）
            </option>
          </select>
        </label>
      </div>

      <details class="mt-2.5 rounded border border-base-300 p-2">
        <summary class="cursor-pointer text-xs text-base-content/70">更多筛选</summary>
        <div class="mt-2 grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
          <fieldset class="form-control sm:col-span-2 xl:col-span-3">
            <legend class="mb-1 text-xs text-base-content/60">缺失的字段（全部缺失才命中）</legend>
            <div class="flex flex-wrap gap-x-3 gap-y-1">
              <label
                v-for="field in MISSING_FIELD_OPTIONS"
                :key="field"
                class="flex cursor-pointer items-center gap-1 text-xs"
              >
                <input v-model="form.missing_fields" type="checkbox" :value="field" class="checkbox checkbox-xs" />
                {{ FIELD_LABELS[field] ?? field }}
              </label>
            </div>
          </fieldset>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">实际透明像素</span>
            <select v-model="form.transparent" class="select select-sm w-full">
              <option value="">不限</option>
              <option value="true">有透明</option>
              <option value="false">不透明</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">含 Alpha 通道</span>
            <select v-model="form.has_alpha_channel" class="select select-sm w-full">
              <option value="">不限</option>
              <option value="true">是</option>
              <option value="false">否</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">槽位数</span>
            <input v-model="form.slot_count" class="input input-sm w-full" inputmode="numeric" placeholder="例如 8" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">播放帧数</span>
            <input
              v-model="form.playback_frame_count"
              class="input input-sm w-full"
              inputmode="numeric"
              placeholder="例如 7"
            />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">FPS</span>
            <input v-model="form.fps" class="input input-sm w-full" inputmode="decimal" placeholder="例如 12" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">循环</span>
            <select v-model="form.loop" class="select select-sm w-full">
              <option value="">不限</option>
              <option value="true">循环</option>
              <option value="false">单次</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">单帧宽</span>
            <input v-model="form.cell_width" class="input input-sm w-full" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">单帧高</span>
            <input v-model="form.cell_height" class="input input-sm w-full" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">源图宽</span>
            <input v-model="form.width" class="input input-sm w-full" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">源图高</span>
            <input v-model="form.height" class="input input-sm w-full" inputmode="numeric" />
          </label>
        </div>
        <p class="mt-2 text-[11px] text-base-content/50">单帧宽高需同时填写才会按单帧尺寸筛选。</p>
      </details>

      <div class="mt-2.5 flex flex-wrap items-center gap-2">
        <button type="submit" class="btn btn-primary btn-sm" :disabled="props.loading">应用筛选</button>
        <button type="button" class="btn btn-ghost btn-sm" :disabled="props.loading" @click="reset">
          重置条件
        </button>
        <span class="text-[11px] text-base-content/50">显式筛选优先于搜索词中解析出的条件。</span>
      </div>
    </details>

    <details class="text-xs text-base-content/60">
      <summary class="cursor-pointer select-none">查询语法提示</summary>
      <div class="mt-1.5 leading-relaxed">
        可用语法：<code class="rounded bg-base-200 px-1">7帧 12fps 循环</code>、
        <code class="rounded bg-base-200 px-1">64x64</code>、
        <code class="rounded bg-base-200 px-1">tag:受击</code>。只返回活跃素材的当前版本，已移入回收站的素材不会出现。
      </div>
    </details>
  </form>
</template>
