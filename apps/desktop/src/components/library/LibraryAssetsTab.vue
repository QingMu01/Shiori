<script setup lang="ts">
import { computed, nextTick, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from "vue";

import AssetDetailPanel from "./AssetDetailPanel.vue";
import LibraryFilters from "./LibraryFilters.vue";
import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import JsonDetails from "../ui/JsonDetails.vue";
import Thumbnail from "../ui/Thumbnail.vue";
import { useAssetSearch } from "../../composables/useAssetSearch.ts";
import { api } from "../../core/api.ts";
import { createDebounced } from "../../core/debounce.ts";
import { formatTime, shortId } from "../../core/format.ts";
import { ASSET_CLASS_LABELS, FRAME_MODE_LABELS, PROCESSING_LABELS, label } from "../../core/labels.ts";
import { emptySearchParams } from "../../core/library.ts";
import { getActiveLibraryId, makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import { libraryHandoffMatches } from "../../core/workspace.ts";
import type {
  ApiError,
  LifecycleItemResult,
  MoveAssetItemResult,
  Params,
  SearchCard,
} from "../../core/types/index.ts";
import { collections, loadCollections } from "../../stores/collections.ts";
import { events } from "../../stores/events.ts";
import { facets as libraryFacets, loadFacets } from "../../stores/facets.ts";
import { navigation, openAgents, openImport, openInbox } from "../../stores/navigation.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const {
  result: searchResult,
  loading: searchLoading,
  error: searchError,
  page: searchPage,
  params: searchParams,
  search: runSearch,
  nextPage: nextSearchPage,
  previousPage: previousSearchPage,
  refresh: refreshSearch,
} = useAssetSearch();

const filterKey = ref(0);
const selectedId = ref<string | null>(null);
const selectedIds = ref<string[]>([]);
const detailRefresh = ref(0);
const detailCloseRef = ref<HTMLButtonElement | null>(null);

const selectedSet = computed(() => new Set(selectedIds.value));
const facetTags = computed(
  () => libraryFacets.fields?.find((field) => field.name === "tags")?.values.map((value) => value.value) ?? [],
);
const facetSeries = computed(
  () =>
    libraryFacets.fields?.find((field) => field.name === "series")?.values.map((value) => value.value) ?? [],
);
const facetCategories = computed(
  () =>
    libraryFacets.fields?.find((field) => field.name === "category")?.values.map((value) => value.value) ?? [],
);

const hasCriteria = computed(() => hasSearchCriteria(searchParams.value));

const isEmptyLibrary = computed(
  () =>
    !searchLoading.value &&
    !searchError.value &&
    searchResult.value !== null &&
    !hasCriteria.value &&
    searchResult.value.retrieval.coverage.total_active === 0,
);

// --- move modal -------------------------------------------------------------

const moveOpen = ref(false);
const movePath = ref("/");
const moveBusy = ref(false);
const moveError = ref<ApiError | null>(null);
const moveFailures = ref<MoveAssetItemResult[]>([]);
const movePartial = ref<{ ok: number; fail: number } | null>(null);

// --- trash confirmation -----------------------------------------------------

const confirmTrashOpen = ref(false);
const trashBusy = ref(false);
const trashError = ref<ApiError | null>(null);
const trashApproval = ref(false);
const trashFailures = ref<LifecycleItemResult[]>([]);
const trashConfirmMessage = computed(
  () =>
    `将选中的 ${selectedIds.value.length} 个素材移入回收站？回收站素材到期后会被自动清除，期间可在「回收站」恢复。`,
);

function hasSearchCriteria(params: Params | null): boolean {
  if (!params) return false;
  const record = params as Record<string, unknown>;
  if (typeof record.query === "string" && record.query.trim()) return true;
  const filters = record.filters;
  return typeof filters === "object" && filters !== null && Object.keys(filters).length > 0;
}

function factsText(card: SearchCard): string {
  const facts = card.facts;
  const parts = [
    `${facts.source_width}×${facts.source_height}`,
    `${label(FRAME_MODE_LABELS, facts.frame_structure_mode)} · ${facts.slot_count} 槽`,
  ];
  if (facts.playback_frame_count !== undefined) parts.push(`${facts.playback_frame_count} 帧`);
  if (facts.fps !== undefined) parts.push(`${facts.fps} fps`);
  if (facts.loop !== undefined) parts.push(facts.loop ? "循环" : "单次");
  if (!facts.is_fully_opaque) parts.push("透明");
  return parts.join(" · ");
}

const interpretationText = computed(() => {
  const value = searchResult.value?.interpretation;
  if (!value) return "";
  const parts: string[] = [];
  if (value.terms.length > 0) parts.push(`检索词：${value.terms.join(" ")}`);
  const intents = value.soft_intents.map((intent) => `${intent.kind}:${intent.value}`);
  if (intents.length > 0) parts.push(`软意图：${intents.join("、")}`);
  const filters = Object.entries(value.effective_filters);
  if (filters.length > 0) {
    parts.push(`生效过滤：${filters.map(([key, item]) => `${key}=${JSON.stringify(item)}`).join(" ")}`);
  }
  return parts.join("　");
});

// --- search and navigation --------------------------------------------------

function consumeOpenAsset(): void {
  const assetId = navigation.openAssetId;
  if (!assetId) return;
  if (!libraryHandoffMatches(navigation.openAssetLibraryId, getActiveLibraryId())) return;
  navigation.openAssetId = null;
  navigation.openAssetLibraryId = null;
  selectAsset(assetId);
}

let activatedOnce = false;
let active = true;

const EVENT_REFRESH_DEBOUNCE_MS = 200;
const eventRefresh = createDebounced(() => {
  void refreshSearch();
}, EVENT_REFRESH_DEBOUNCE_MS);
const facetRefresh = createDebounced(() => {
  void loadFacets();
}, EVENT_REFRESH_DEBOUNCE_MS);

onMounted(() => {
  active = true;
  consumeOpenAsset();
  void Promise.allSettled([
    loadCollections(),
    loadFacets(),
    runSearch(emptySearchParams(24)),
  ]);
});

onActivated(() => {
  active = true;
  // The first activation follows onMounted; later activations re-read the current query.
  if (!activatedOnce) {
    activatedOnce = true;
    return;
  }
  if (searchParams.value) void refreshSearch();
  void loadFacets();
});

onDeactivated(() => {
  active = false;
  eventRefresh.cancel();
  facetRefresh.cancel();
});

onBeforeUnmount(() => {
  active = false;
  eventRefresh.cancel();
  facetRefresh.cancel();
});

watch(
  () => [navigation.openAssetId, navigation.openAssetLibraryId] as const,
  ([assetId]) => {
    if (!active || !assetId) return;
    consumeOpenAsset();
  },
);

watch(
  () => events.assets,
  () => {
    if (!active) return;
    eventRefresh.schedule();
    facetRefresh.schedule();
  },
);

watch(
  () => events.collections,
  () => {
    if (!active) return;
    facetRefresh.schedule();
  },
);

watch(
  () => searchResult.value?.items,
  (items) => {
    if (!items) return;
    const visible = new Set(items.map((item) => item.asset_id));
    if (selectedIds.value.some((id) => !visible.has(id))) {
      selectedIds.value = selectedIds.value.filter((id) => visible.has(id));
    }
  },
);

watch(isEmptyLibrary, (empty) => {
  if (!empty) return;
  selectedId.value = null;
  selectedIds.value = [];
});

function selectAsset(assetId: string): void {
  if (assetId === selectedId.value) {
    detailRefresh.value += 1;
    return;
  }
  selectedId.value = assetId;
  void nextTick(() => detailCloseRef.value?.focus());
}

function closeDetail(): void {
  selectedId.value = null;
}

function onDetailChanged(): void {
  void refreshSearch();
}

function clearActionFeedback(): void {
  trashError.value = null;
  trashApproval.value = false;
  trashFailures.value = [];
}

function clearTrashFeedback(): void {
  trashError.value = null;
  trashApproval.value = false;
  trashFailures.value = [];
}

async function onSearch(params: Record<string, unknown>): Promise<void> {
  selectedIds.value = [];
  clearActionFeedback();
  await runSearch(params);
}

async function clearSearch(): Promise<void> {
  filterKey.value += 1;
  selectedIds.value = [];
  clearActionFeedback();
  await runSearch(emptySearchParams(24));
}

async function nextPage(): Promise<void> {
  if (searchLoading.value) return;
  selectedIds.value = [];
  clearActionFeedback();
  await nextSearchPage();
}

async function previousPage(): Promise<void> {
  if (searchLoading.value) return;
  selectedIds.value = [];
  clearActionFeedback();
  await previousSearchPage();
}

async function refreshAfterBulkAction(): Promise<void> {
  await refreshSearch();
  detailRefresh.value += 1;
}

// --- multi-select -----------------------------------------------------------

function toggleSelected(assetId: string): void {
  if (selectedIds.value.includes(assetId)) {
    selectedIds.value = selectedIds.value.filter((id) => id !== assetId);
  } else {
    selectedIds.value = [...selectedIds.value, assetId];
  }
}

function clearSelection(): void {
  selectedIds.value = [];
}

// --- move -------------------------------------------------------------------

function openMoveModal(): void {
  if (selectedIds.value.length === 0) return;
  movePath.value = "/";
  moveError.value = null;
  moveFailures.value = [];
  movePartial.value = null;
  moveOpen.value = true;
}

async function submitMove(): Promise<void> {
  if (moveBusy.value || selectedIds.value.length === 0) return;
  const ids = [...selectedIds.value];
  const path = movePath.value.trim() || "/";
  moveBusy.value = true;
  moveError.value = null;
  moveFailures.value = [];
  movePartial.value = null;
  try {
    const outcome = await api.assetsMove(
      { items: ids.map((asset_id) => ({ asset_id, placement: { path } })) },
      newIdempotencyKey("assets.move"),
    );
    if (outcome.items.length === 0) {
      moveError.value = makeError("internal", "Core 没有返回移动结果。");
      return;
    }
    const failed = outcome.items.filter((item) => !item.ok);
    const succeededIds = outcome.items.filter((item) => item.ok).map((item) => item.asset_id);
    if (failed.length === 0) {
      notify({
        kind: "success",
        title: `已移动 ${outcome.success_count} 个素材`,
        detail: `新位置：${path}`,
      });
      moveOpen.value = false;
      selectedIds.value = [];
      await refreshAfterBulkAction();
      return;
    }
    moveFailures.value = failed;
    movePartial.value = { ok: outcome.success_count, fail: outcome.failure_count };
    selectedIds.value = failed.map((item) => item.asset_id);
    if (succeededIds.length > 0) {
      await refreshAfterBulkAction();
      notify({
        kind: "warning",
        title: `已移动 ${outcome.success_count} 个，${outcome.failure_count} 个失败`,
        detail: "失败项已保留选中，可修改路径后重试。",
      });
    }
  } catch (caught) {
    moveError.value = normalizeError(caught);
    notifyError("移动失败", caught);
  } finally {
    moveBusy.value = false;
  }
}

// --- trash ------------------------------------------------------------------

function isApprovalRequired(error: ApiError): boolean {
  if (error.code === "out_of_scope" || error.code === "approval_required") return true;
  const reason = typeof error.details.reason === "string" ? error.details.reason : "";
  return (
    reason === "approval_required" ||
    error.details.approval_required === true ||
    typeof error.details.approval_id === "string"
  );
}

function askTrash(): void {
  if (selectedIds.value.length === 0) return;
  clearTrashFeedback();
  confirmTrashOpen.value = true;
}

async function confirmTrash(): Promise<void> {
  if (trashBusy.value || selectedIds.value.length === 0) return;
  const ids = [...selectedIds.value];
  trashBusy.value = true;
  clearTrashFeedback();
  try {
    const outcome = await api.assetsTrash(
      { items: ids.map((asset_id) => ({ asset_id })) },
      newIdempotencyKey("assets.trash"),
    );
    confirmTrashOpen.value = false;
    if (outcome.items.length === 0) {
      trashError.value = makeError("internal", "Core 没有返回移入回收站的结果。");
      return;
    }
    const failed = outcome.items.filter((item) => !item.ok);
    if (failed.length === 0) {
      const purgeAfter = outcome.items.find((item) => item.purge_after)?.purge_after;
      notify({
        kind: "success",
        title: `已将 ${outcome.success_count} 个素材移入回收站`,
        detail: purgeAfter ? `到期物理清除时间：${formatTime(purgeAfter)}` : "可在「回收站」中恢复。",
      });
      selectedIds.value = [];
      await refreshAfterBulkAction();
      return;
    }
    trashFailures.value = failed;
    const succeeded = outcome.items.filter((item) => item.ok).map((item) => item.asset_id);
    selectedIds.value = failed.map((item) => item.asset_id);
    if (succeeded.length > 0) {
      await refreshAfterBulkAction();
      notify({
        kind: "warning",
        title: `已移入回收站 ${outcome.success_count} 个，${outcome.failure_count} 个失败`,
        detail: "失败项已保留选中。",
      });
    } else {
      notifyError("移入回收站失败", failed[0]?.error ?? makeError("internal", "移入回收站失败。"));
    }
  } catch (caught) {
    confirmTrashOpen.value = false;
    const error = normalizeError(caught);
    trashError.value = error;
    if (isApprovalRequired(error)) {
      trashApproval.value = true;
      notify({
        kind: "warning",
        title: "已创建审批请求",
        detail: "请到「待处理 > 审批」批准后再试。",
      });
    } else {
      notifyError("移入回收站失败", caught);
    }
  } finally {
    trashBusy.value = false;
  }
}
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <template v-if="isEmptyLibrary">
      <section class="card bg-base-100 shadow-sm">
        <div class="card-body gap-4 p-5 sm:p-6">
          <div class="min-w-0">
            <h2 class="text-lg font-semibold">素材库还是空的</h2>
            <p class="mt-1 text-sm text-base-content/70">
              按下面三步开始使用：先把素材导入素材库，再连接你的 AI 让它帮忙整理；需要你确认的操作会出现在「待处理」。
            </p>
          </div>
          <ol class="flex flex-col gap-2.5">
            <li class="flex flex-wrap items-center gap-3 rounded-box border border-base-300 p-3">
              <span class="badge badge-primary badge-sm shrink-0">1</span>
              <span class="min-w-0 flex-1 text-sm">导入第一批素材（拖拽 PNG 到窗口或点击导入）</span>
              <button type="button" class="btn btn-primary btn-sm shrink-0" @click="openImport()">导入素材</button>
            </li>
            <li class="flex flex-wrap items-center gap-3 rounded-box border border-base-300 p-3">
              <span class="badge badge-primary badge-sm shrink-0">2</span>
              <span class="min-w-0 flex-1 text-sm">连接你的 AI，让它通过 MCP 访问素材库</span>
              <button type="button" class="btn btn-outline btn-sm shrink-0" @click="openAgents()">连接 AI</button>
            </li>
            <li class="flex flex-wrap items-center gap-3 rounded-box border border-base-300 p-3">
              <span class="badge badge-primary badge-sm shrink-0">3</span>
              <span class="min-w-0 flex-1 text-sm">在「待处理」里批准 AI 发来的请求</span>
              <button type="button" class="btn btn-outline btn-sm shrink-0" @click="openInbox('approvals')">
                打开待处理
              </button>
            </li>
          </ol>
          <p class="text-xs text-base-content/50">
            提示：可以直接把 PNG 文件或文件夹拖到窗口任意位置，松开后会自动打开导入页；也可以点击「导入素材」开始。
          </p>
        </div>
      </section>
    </template>

    <template v-else>
      <section class="card bg-base-100 shadow-sm">
        <div class="card-body gap-3 p-3 sm:p-4">
          <LibraryFilters
            :key="filterKey"
            :collections="collections.items"
            :tags="facetTags"
            :series="facetSeries"
            :categories="facetCategories"
            :loading="searchLoading"
            @search="onSearch"
          />
        </div>
      </section>

      <div v-if="searchError" class="card bg-base-100 shadow-sm">
        <div class="card-body gap-2 p-3 sm:p-4">
          <ErrorNotice :error="searchError" title="搜索失败" />
          <div>
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="searchLoading"
              @click="refreshSearch()"
            >
              重试
            </button>
          </div>
        </div>
      </div>

      <section class="card min-w-0 bg-base-100 shadow-sm">
        <div class="card-body gap-3 p-3 sm:p-4">
          <div class="flex flex-wrap items-center gap-2">
            <h2 class="card-title text-base">素材</h2>
            <span v-if="searchResult" class="text-xs text-base-content/60">
              {{ searchResult.items.length }} 条{{ searchResult.has_more ? "（还有更多）" : "" }} · 第
              {{ searchPage }} 页
            </span>
            <span v-if="searchLoading" class="loading loading-spinner loading-xs"></span>
            <button
              type="button"
              class="btn btn-ghost btn-xs"
              :disabled="searchLoading || !searchParams"
              @click="refreshSearch()"
            >
              刷新
            </button>
            <div class="ml-auto flex gap-1">
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="searchPage <= 1 || searchLoading"
                @click="previousPage()"
              >
                上一页
              </button>
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="!searchResult?.has_more || searchLoading"
                @click="nextPage()"
              >
                下一页
              </button>
            </div>
          </div>

          <div
            v-if="selectedIds.length > 0"
            class="flex flex-wrap items-center gap-2 rounded-box border border-primary/40 bg-primary/5 px-3 py-2 text-sm"
          >
            <span class="font-medium">已选择 {{ selectedIds.length }} 项</span>
            <button type="button" class="btn btn-ghost btn-xs" @click="clearSelection">取消选择</button>
            <div class="ml-auto flex flex-wrap items-center gap-2">
              <button type="button" class="btn btn-outline btn-sm" :disabled="trashBusy" @click="openMoveModal">
                移动到…
              </button>
              <button type="button" class="btn btn-outline btn-error btn-sm" :disabled="trashBusy" @click="askTrash">
                移入回收站
              </button>
            </div>
          </div>

          <div
            v-if="trashError || trashFailures.length > 0"
            class="flex flex-col gap-2 rounded-box border border-warning/60 bg-warning/10 p-2.5 text-xs"
          >
            <template v-if="trashError">
              <ErrorNotice
                :error="trashError"
                :title="trashApproval ? '移入回收站需要确认' : '移入回收站失败'"
              />
              <div v-if="trashApproval" class="flex flex-wrap items-center gap-2">
                <span class="text-base-content/80">已创建审批请求，请到「待处理 > 审批」批准。</span>
                <button type="button" class="btn btn-warning btn-xs" @click="openInbox('approvals')">
                  去待处理
                </button>
              </div>
            </template>
            <template v-if="trashFailures.length > 0">
              <div class="font-medium">以下素材未能移入回收站：</div>
              <div v-for="item in trashFailures" :key="item.asset_id" class="flex flex-col gap-1">
                <span class="font-mono text-[11px] text-base-content/70">{{ shortId(item.asset_id) }}</span>
                <ErrorNotice v-if="item.error" :error="item.error" compact />
              </div>
            </template>
            <button type="button" class="btn btn-ghost btn-xs self-start" @click="clearTrashFeedback">
              关闭提示
            </button>
          </div>

          <div
            v-if="searchResult && searchResult.suggestions.length > 0"
            class="rounded-box border border-info/30 bg-info/10 p-2.5 text-xs"
          >
            <div class="font-medium">可以这样调整检索</div>
            <ul class="mt-1 list-disc space-y-0.5 pl-4 text-base-content/80">
              <li v-for="suggestion in searchResult.suggestions" :key="suggestion">{{ suggestion }}</li>
            </ul>
          </div>

          <div
            v-if="searchLoading && !searchResult"
            class="flex items-center justify-center gap-2 py-12 text-sm text-base-content/60"
          >
            <span class="loading loading-spinner loading-sm"></span>
            正在加载素材…
          </div>
          <div v-else-if="!searchResult" class="py-12 text-center text-sm text-base-content/60">
            设置条件后点击「搜索」；也可以直接浏览当前全部素材。
          </div>
          <div
            v-else-if="searchResult.items.length === 0"
            class="flex flex-col items-center gap-2 py-12 text-center text-sm text-base-content/60"
          >
            <p>没有匹配的素材。</p>
            <p v-if="hasCriteria" class="text-xs">试试放宽筛选条件，或清空关键词后重新搜索。</p>
            <button
              v-if="hasCriteria"
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="searchLoading"
              @click="clearSearch"
            >
              清除条件
            </button>
          </div>
          <div v-else class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 2xl:grid-cols-4">
            <article
              v-for="card in searchResult.items"
              :key="`${card.asset_id}:${card.frame_key ?? ''}`"
              class="card cursor-pointer border border-base-300 bg-base-100 transition-colors hover:border-primary"
              :class="{ 'ring-2 ring-primary': card.asset_id === selectedId }"
              @click="selectAsset(card.asset_id)"
            >
              <div class="card-body gap-1.5 p-2">
                <div class="flex min-w-0 items-start gap-1.5">
                  <label class="flex shrink-0 cursor-pointer items-center pt-0.5" @click.stop>
                    <input
                      type="checkbox"
                      class="checkbox checkbox-xs"
                      :checked="selectedSet.has(card.asset_id)"
                      :aria-label="`选择 ${card.title || shortId(card.asset_id)}`"
                      @change="toggleSelected(card.asset_id)"
                    />
                  </label>
                  <div class="min-w-0 flex-1 text-xs font-medium break-words">
                    {{ card.title || "（无标题）" }}
                  </div>
                </div>
                <Thumbnail
                  :preview-ref="card.preview_ref"
                  :inline="card.inline_preview"
                  :alt="card.title ?? card.asset_id"
                  :lazy="true"
                />
                <div class="flex flex-wrap items-center gap-1">
                  <Badge :text="label(ASSET_CLASS_LABELS, card.asset_class)" tone="ghost" />
                  <Badge v-if="card.frame_key" :text="`帧 ${card.frame_key}`" tone="info" />
                  <Badge v-if="card.series" :text="`系列：${card.series}`" tone="ghost" />
                  <Badge
                    v-if="card.processing.previews !== 'ready'"
                    :text="`预览${label(PROCESSING_LABELS, card.processing.previews)}`"
                    tone="warning"
                  />
                </div>
                <div class="text-[11px] text-base-content/60">{{ factsText(card) }}</div>
                <div class="flex flex-wrap gap-1">
                  <span v-for="tag in card.tags.slice(0, 3)" :key="tag" class="badge badge-ghost badge-xs">
                    {{ tag }}
                  </span>
                  <span v-if="card.tags.length > 3" class="text-[10px] text-base-content/60">
                    +{{ card.tags.length - 3 }}
                  </span>
                </div>
              </div>
            </article>
          </div>

          <details v-if="searchResult" class="text-xs text-base-content/60">
            <summary class="cursor-pointer select-none">搜索细节（高级）</summary>
            <div class="mt-1.5 flex flex-col gap-1">
              <div v-if="interpretationText">{{ interpretationText }}</div>
              <div v-if="searchResult.retrieval.modes_used.length > 0">
                召回路径：{{ searchResult.retrieval.modes_used.join("、") }}
              </div>
              <div v-for="note in searchResult.retrieval.notes" :key="note" class="text-warning">{{ note }}</div>
              <div>
                索引代次 {{ searchResult.index_generation }} · 活跃素材
                {{ searchResult.retrieval.coverage.total_active }}
              </div>
              <JsonDetails :value="searchResult.interpretation" label="查看查询理解" />
            </div>
          </details>
        </div>
      </section>
    </template>

    <dialog class="modal" :class="{ 'modal-open': selectedId !== null }" aria-label="素材详情">
      <div
        class="modal-box flex max-h-[92vh] w-[min(78rem,calc(100vw-2rem))] max-w-none flex-col overflow-hidden p-0"
      >
        <div class="flex items-center justify-between gap-3 border-b border-base-300 px-4 py-2.5">
          <h3 class="text-base font-semibold">素材详情</h3>
          <button
            ref="detailCloseRef"
            type="button"
            class="btn btn-ghost btn-sm btn-square"
            aria-label="关闭详情"
            @click="closeDetail"
          >
            ✕
          </button>
        </div>
        <div class="min-h-0 flex-1 overflow-auto p-4">
          <AssetDetailPanel
            v-if="selectedId"
            :asset-id="selectedId"
            :refresh-signal="detailRefresh"
            @changed="onDetailChanged"
            @open-asset="selectAsset"
          />
        </div>
      </div>
      <div class="modal-backdrop" @click="closeDetail"></div>
    </dialog>

    <dialog class="modal" :class="{ 'modal-open': moveOpen }">
      <div class="modal-box max-w-lg">
        <h3 class="text-lg font-semibold">移动所选素材</h3>
        <p class="mt-1 text-xs text-base-content/60">
          当前选中 {{ selectedIds.length }} 个素材；非根目录路径在活跃素材间唯一，根目录 / 可共享。
        </p>
        <form class="mt-4 flex flex-col gap-3" @submit.prevent="submitMove">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">目标位置路径</span>
            <input
              v-model="movePath"
              class="input input-sm w-full font-mono"
              placeholder="/"
              :disabled="moveBusy"
            />
            <span class="mt-1 text-[11px] text-base-content/50">根目录填 /；其他示例：/effects/burst。</span>
          </label>
          <ErrorNotice v-if="moveError" :error="moveError" title="移动失败" />
          <template v-if="movePartial">
            <div class="text-xs text-base-content/70">
              已成功移动 {{ movePartial.ok }} 项，{{ movePartial.fail }} 项失败；失败项已保留选中，可修改路径后重试。
            </div>
            <div class="flex max-h-40 flex-col gap-1.5 overflow-auto">
              <div v-for="item in moveFailures" :key="item.asset_id" class="flex flex-col gap-1">
                <span class="font-mono text-[11px] text-base-content/60">{{ shortId(item.asset_id) }}</span>
                <ErrorNotice v-if="item.error" :error="item.error" compact />
              </div>
            </div>
          </template>
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="moveBusy" @click="moveOpen = false">
              取消
            </button>
            <button
              type="submit"
              class="btn btn-primary btn-sm"
              :disabled="moveBusy || selectedIds.length === 0"
            >
              <span v-if="moveBusy" class="loading loading-spinner loading-xs"></span>
              {{ movePartial ? "重试移动" : "移动到此处" }}
            </button>
          </div>
        </form>
      </div>
      <div class="modal-backdrop" @click="!moveBusy && (moveOpen = false)"></div>
    </dialog>

    <ConfirmDialog
      :open="confirmTrashOpen"
      title="移入回收站"
      :message="trashConfirmMessage"
      confirm-label="移入回收站"
      danger
      :busy="trashBusy"
      @confirm="confirmTrash"
      @cancel="confirmTrashOpen = false"
    />
  </div>
</template>
