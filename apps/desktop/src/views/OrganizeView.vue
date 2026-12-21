<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";

import AssetContentActions from "../components/AssetContentActions.vue";
import AssetPreviewPanel from "../components/AssetPreviewPanel.vue";
import AssetSearchForm from "../components/AssetSearchForm.vue";
import Badge from "../components/Badge.vue";
import CollectionsPanel from "../components/CollectionsPanel.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import FieldTable from "../components/FieldTable.vue";
import HistoryPanel from "../components/HistoryPanel.vue";
import JsonDetails from "../components/JsonDetails.vue";
import MetadataEditor from "../components/MetadataEditor.vue";
import RestoreAssetPanel from "../components/RestoreAssetPanel.vue";
import SuggestionsPanel from "../components/SuggestionsPanel.vue";
import Thumbnail from "../components/Thumbnail.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { formatBytes, formatTime, jsonText, shortId } from "../core/format.ts";
import {
  ASSET_CLASS_LABELS,
  FIELD_LABELS,
  FRAME_MODE_LABELS,
  LIFECYCLE_LABELS,
  PROCESSING_LABELS,
  label,
} from "../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type {
  ApiError,
  AssetsGetResult,
  AssetView,
  FacetField,
  FieldPolicy,
  MachineSuggestions,
  SearchCard,
  SearchResult,
} from "../core/types.ts";
import { collections, loadCollections } from "../stores/collections.ts";
import { events } from "../stores/events.ts";
import { navigation } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";

type Tab = "metadata" | "suggestions" | "history" | "technical";
const TABS: readonly { id: Tab; text: string }[] = [
  { id: "metadata", text: "字段与编辑" },
  { id: "suggestions", text: "机器建议" },
  { id: "history", text: "修订历史" },
  { id: "technical", text: "技术信息" },
];

// --- search -----------------------------------------------------------------

const lastParams = ref<Record<string, unknown> | null>(null);
const cursorStack = ref<string[]>([]);
const result = ref<SearchResult | null>(null);
const searchLoader = useLoader();
const facets = ref<FacetField[] | null>(null);

async function runSearch(params: Record<string, unknown>, cursor?: string): Promise<void> {
  const request = cursor ? { ...params, cursor } : params;
  const outcome = await searchLoader.run(() => api.assetsSearch(request));
  if (!outcome) return;
  result.value = outcome;
}

function onSearch(params: Record<string, unknown>): void {
  lastParams.value = params;
  cursorStack.value = [];
  void runSearch(params);
}

function currentCursor(): string | undefined {
  return cursorStack.value[cursorStack.value.length - 1];
}

function nextPage(): void {
  const cursor = result.value?.next_cursor;
  if (!cursor || !lastParams.value) return;
  cursorStack.value.push(cursor);
  void runSearch(lastParams.value, cursor);
}

function previousPage(): void {
  cursorStack.value.pop();
  if (lastParams.value) void runSearch(lastParams.value, currentCursor());
}

/** Re-reads the current page; a cursor invalidated by new results falls back to page one. */
async function refreshSearch(): Promise<void> {
  if (!lastParams.value) return;
  const cursor = currentCursor();
  await runSearch(lastParams.value, cursor);
  if (cursor && searchLoader.error.value?.details.reason === "invalid_cursor") {
    cursorStack.value = [];
    await runSearch(lastParams.value);
  }
}

const facetTags = computed(() => facets.value?.find((field) => field.name === "tags")?.values ?? []);
const facetSeries = computed(() => facets.value?.find((field) => field.name === "series")?.values ?? []);

onMounted(async () => {
  await loadCollections();
  // Facets only seed the input suggestions; a Core without a field is fine.
  for (const field of ["tags", "series"]) {
    api
      .facetsList({ fields: [field] })
      .then((outcome) => {
        facets.value = [...(facets.value ?? []).filter((item) => item.name !== field), ...outcome.fields];
      })
      .catch(() => undefined);
  }
  if (navigation.openAssetId) {
    void selectAsset(navigation.openAssetId);
    navigation.openAssetId = null;
  }
});

// --- selected asset ---------------------------------------------------------

const selectedId = ref<string | null>(null);
const asset = ref<AssetView | null>(null);
const suggestions = ref<MachineSuggestions | null>(null);
const assetError = ref<ApiError | null>(null);
const assetLoader = useLoader();
const suggestionsUnsupported = ref<ApiError | null>(null);
const fieldPolicies = ref<FieldPolicy[] | null>(null);
const activeTab = ref<Tab>("metadata");
// Field table's "编辑" button starts the editor through this counter.
const editSignal = ref(0);

async function loadFieldPolicies(): Promise<void> {
  try {
    fieldPolicies.value = (await api.adminFieldPolicyList()).policies;
  } catch {
    fieldPolicies.value = null;
  }
}

/**
 * Reads the asset with machine suggestions. A Core built before
 * `include_suggestions` existed rejects the unknown field; the asset is then
 * read without it and the suggestions panel reports the capability as missing.
 */
async function fetchAsset(assetId: string): Promise<AssetsGetResult> {
  try {
    return await api.assetsGet({ items: [{ asset_id: assetId }], include_suggestions: true });
  } catch (caught) {
    const error = normalizeError(caught);
    if (error.code === "invalid_request" && error.details.field === "include_suggestions" && error.details.reason === "unknown_field") {
      suggestionsUnsupported.value = makeError("internal", "当前 Core 的 assets.get 不支持 include_suggestions。", {
        reason: "not_implemented",
        method: "assets.get",
      });
      return api.assetsGet({ items: [{ asset_id: assetId }] });
    }
    throw error;
  }
}

async function reloadAsset(): Promise<void> {
  const id = selectedId.value;
  if (!id) return;
  const outcome = await assetLoader.run(() => fetchAsset(id));
  if (!outcome || id !== selectedId.value) return;
  const item = outcome.items[0];
  if (item?.ok && item.asset) {
    asset.value = item.asset;
    suggestions.value = item.suggestions ?? null;
    assetError.value = null;
  } else {
    asset.value = null;
    suggestions.value = null;
    assetError.value = item?.error ?? normalizeError(new Error("Core 没有返回该资产。"));
  }
}

async function selectAsset(assetId: string): Promise<void> {
  if (assetId === selectedId.value && asset.value) return;
  selectedId.value = assetId;
  asset.value = null;
  suggestions.value = null;
  assetError.value = null;
  await reloadAsset();
  if (fieldPolicies.value === null) await loadFieldPolicies();
}

watch(
  () => navigation.openAssetId,
  (assetId) => {
    if (assetId) {
      void selectAsset(assetId);
      navigation.openAssetId = null;
    }
  },
);

// Asset events invalidate both the result page and the open asset. The editor
// keeps its own draft and revision precondition, so a reload cannot lose edits.
watch(
  () => events.assets,
  () => {
    void refreshSearch();
    if (selectedId.value) void reloadAsset();
  },
);

function onContentChanged(): void {
  void reloadAsset();
  void refreshSearch();
}

function onAssetRestored(assetId: string): void {
  void refreshSearch();
  if (selectedId.value === assetId) void reloadAsset();
}

async function reviewField(field: string): Promise<void> {
  const current = asset.value;
  if (!current) return;
  try {
    const outcome = await api.reviewMetadata(
      {
        items: [
          {
            asset_id: current.asset_id,
            expected_metadata_revision: current.metadata_revision,
            fields: [field],
          },
        ],
      },
      newIdempotencyKey("assets.review_metadata"),
    );
    const item = outcome.items[0];
    if (item?.ok) notify({ kind: "success", title: `已复核：${item.fields.map((name) => label(FIELD_LABELS, name)).join("、") || "字段"}` });
    else if (item?.error) notifyError("复核失败", item.error);
    await reloadAsset();
  } catch (caught) {
    notifyError("复核失败", caught);
  }
}

function factsText(card: SearchCard): string {
  const facts = card.facts;
  const parts = [`${facts.source_width}×${facts.source_height}`, `${label(FRAME_MODE_LABELS, facts.frame_structure_mode)} · ${facts.slot_count} 槽`];
  if (facts.playback_frame_count !== undefined) parts.push(`${facts.playback_frame_count} 帧`);
  if (facts.fps !== undefined) parts.push(`${facts.fps} fps`);
  if (facts.loop !== undefined) parts.push(facts.loop ? "循环" : "单次");
  if (!facts.is_fully_opaque) parts.push("透明");
  return parts.join(" · ");
}

const interpretationText = computed(() => {
  const value = result.value?.interpretation;
  if (!value) return "";
  const parts: string[] = [];
  if (value.terms.length > 0) parts.push(`检索词：${value.terms.join(" ")}`);
  const intents = value.soft_intents.map((intent) => `${intent.kind}:${intent.value}`);
  if (intents.length > 0) parts.push(`软意图：${intents.join("、")}`);
  const filters = Object.entries(value.effective_filters);
  if (filters.length > 0) parts.push(`生效过滤：${filters.map(([key, item]) => `${key}=${JSON.stringify(item)}`).join(" ")}`);
  return parts.join("　");
});

const version = computed(() => asset.value?.version ?? null);
const derivation = computed(() => asset.value?.derivation ?? null);
const derivedFromRelations = computed(() =>
  (asset.value?.metadata.fields.relations ?? []).filter((relation) => relation.kind === "derived_from"),
);
const LIFECYCLE_TONE = { active: "success", trashed: "warning", purged: "error" } as const;

function openRelatedAsset(assetId: string): void {
  void selectAsset(assetId);
}
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[19rem_minmax(0,1fr)] 2xl:grid-cols-[19rem_minmax(0,1fr)_minmax(0,30rem)]">
    <aside class="card bg-base-100 shadow-sm xl:sticky xl:top-0 xl:max-h-[calc(100vh-6rem)] xl:overflow-auto">
      <div class="card-body gap-2 p-3">
        <h2 class="card-title text-base">搜索</h2>
        <AssetSearchForm :collections="collections.items" @search="onSearch" />
        <datalist id="shiori-tag-options">
          <option v-for="item in facetTags" :key="item.value" :value="item.value" />
        </datalist>
        <datalist id="shiori-series-options">
          <option v-for="item in facetSeries" :key="item.value" :value="item.value" />
        </datalist>
        <div class="text-xs text-base-content/60">
          可用语法：<code class="rounded bg-base-200 px-1">7帧 12fps 循环</code>、<code class="rounded bg-base-200 px-1">64x64</code>、<code class="rounded bg-base-200 px-1">tag:受击</code>。显式过滤优先于查询解析。
        </div>
        <RestoreAssetPanel @changed="onAssetRestored" />
      </div>
    </aside>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">结果</h2>
        <div class="flex flex-wrap items-center gap-2">
          <span v-if="result" class="text-xs text-base-content/60">
            {{ result.items.length }} 条{{ result.has_more ? "（还有更多）" : "" }} · 索引代次 {{ result.index_generation }}
          </span>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="!lastParams || searchLoader.loading.value" @click="refreshSearch">刷新</button>
          <div class="ml-auto flex gap-1">
            <button type="button" class="btn btn-ghost btn-xs" :disabled="cursorStack.length === 0 || searchLoader.loading.value" @click="previousPage">上一页</button>
            <button type="button" class="btn btn-ghost btn-xs" :disabled="!result?.has_more || searchLoader.loading.value" @click="nextPage">下一页</button>
          </div>
        </div>
        <ErrorNotice v-if="searchLoader.error.value" :error="searchLoader.error.value" title="搜索失败" />
        <div v-if="result" class="flex flex-col gap-1 text-xs text-base-content/70">
          <div v-if="interpretationText">{{ interpretationText }}</div>
          <div v-if="result.retrieval.modes_used.length" class="text-base-content/60">
            召回路径：{{ result.retrieval.modes_used.join("、") }} · 活跃 {{ result.retrieval.coverage.total_active }}
          </div>
          <div v-for="note in result.retrieval.notes" :key="note" class="text-warning">{{ note }}</div>
          <div v-for="suggestion in result.suggestions" :key="suggestion" class="text-info">{{ suggestion }}</div>
          <JsonDetails :value="result.interpretation" label="查看查询理解" />
        </div>
        <div v-if="!result && !searchLoader.loading.value" class="py-16 text-center text-sm text-base-content/60">
          设置条件后点击“搜索”。只返回活跃资产的当前版本。
        </div>
        <div v-else-if="result && result.items.length === 0" class="py-16 text-center text-sm text-base-content/60">没有匹配的资产。</div>
        <div v-else class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
          <article
            v-for="card in result?.items ?? []"
            :key="`${card.asset_id}:${card.frame_key ?? ''}`"
            class="card cursor-pointer border border-base-300 bg-base-100 transition-colors hover:border-primary"
            :class="{ 'ring-2 ring-primary': card.asset_id === selectedId }"
            @click="selectAsset(card.asset_id)"
          >
            <div class="card-body gap-1.5 p-2">
              <Thumbnail :preview-ref="card.preview_ref" :inline="card.inline_preview" :alt="card.title ?? card.asset_id" />
              <div class="text-xs font-medium break-words">{{ card.title || "（无标题）" }}</div>
              <div class="flex flex-wrap items-center gap-1">
                <Badge :text="label(ASSET_CLASS_LABELS, card.asset_class)" tone="ghost" />
                <Badge v-if="card.frame_key" :text="`帧 ${card.frame_key}`" tone="info" />
                <Badge v-if="card.processing.previews !== 'ready'" :text="`预览${label(PROCESSING_LABELS, card.processing.previews)}`" tone="warning" />
              </div>
              <div class="text-[11px] text-base-content/60">{{ factsText(card) }}</div>
              <div class="flex flex-wrap gap-1">
                <span v-for="tag in card.tags.slice(0, 3)" :key="tag" class="badge badge-ghost badge-xs">{{ tag }}</span>
                <span v-if="card.tags.length > 3" class="text-[10px] text-base-content/60">+{{ card.tags.length - 3 }}</span>
              </div>
            </div>
          </article>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm xl:col-span-2 2xl:col-span-1">
      <div class="card-body gap-3">
        <div v-if="!selectedId" class="text-sm text-base-content/60">在结果中点击一个资产以查看预览、元数据、建议与历史。</div>
        <template v-else>
          <div v-if="assetLoader.loading.value && !asset" class="loading loading-spinner loading-sm"></div>
          <ErrorNotice v-if="assetLoader.error.value" :error="assetLoader.error.value" title="无法读取资产" />
          <ErrorNotice v-else-if="assetError" :error="assetError" title="无法读取资产" />
          <template v-if="asset">
            <div class="flex flex-col gap-1">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <div class="break-words text-base font-semibold">{{ asset.metadata.fields.title || "（无标题）" }}</div>
                  <div class="font-mono text-xs text-base-content/60">{{ asset.asset_id }}</div>
                </div>
                <button type="button" class="btn btn-ghost btn-xs" :disabled="assetLoader.loading.value" @click="reloadAsset">刷新</button>
              </div>
              <div class="flex flex-wrap items-center gap-1 text-xs">
                <Badge :text="label(ASSET_CLASS_LABELS, asset.asset_class)" tone="ghost" />
                <Badge :text="label(LIFECYCLE_LABELS, asset.lifecycle.status)" :tone="LIFECYCLE_TONE[asset.lifecycle.status] ?? 'neutral'" />
                <Badge :text="`修订 ${asset.metadata_revision}`" tone="primary" />
                <span class="text-base-content/60">版本 v{{ version?.version_number }}（{{ version?.origin }}）· {{ shortId(asset.current_version_id) }}</span>
              </div>
              <div v-if="asset.lifecycle.status !== 'active'" class="text-xs text-warning">
                资产不在活跃状态：元数据写入会被 Core 拒绝，只能查看。
              </div>
            </div>

            <div
              v-if="derivation || derivedFromRelations.length > 0"
              class="flex flex-col gap-1 rounded border border-base-300 p-2 text-xs"
            >
              <div class="text-sm font-medium">来源与派生</div>
              <template v-if="derivation">
                <div>
                  派生自资产
                  <button
                    type="button"
                    class="link link-hover font-mono"
                    :title="derivation.source_asset_id"
                    @click="openRelatedAsset(derivation.source_asset_id)"
                  >
                    {{ derivation.source_asset_id }}
                  </button>
                  的来源版本 <span class="font-mono">{{ derivation.source_version_id }}</span>
                </div>
                <div class="break-all font-mono text-base-content/70">selection: {{ jsonText(derivation.selection) }}</div>
                <div>
                  处理器 {{ derivation.processor.id }} v{{ derivation.processor.version }} · {{ formatTime(derivation.created_at) }}
                  <template v-if="derivation.source_delivery_id">
                    · 来源交付 <span class="font-mono">{{ derivation.source_delivery_id }}</span> 项 {{ derivation.source_delivery_item_index ?? "—" }}
                  </template>
                </div>
              </template>
              <div v-if="derivedFromRelations.length > 0" class="flex flex-wrap items-center gap-1">
                <span class="text-base-content/60">derived_from 关系：</span>
                <button
                  v-for="relation in derivedFromRelations"
                  :key="relation.asset_id"
                  type="button"
                  class="link link-hover font-mono"
                  :title="relation.asset_id"
                  @click="openRelatedAsset(relation.asset_id)"
                >
                  {{ relation.asset_id }}
                </button>
              </div>
            </div>

            <AssetContentActions :asset="asset" @changed="onContentChanged" />

            <AssetPreviewPanel :asset="asset" />

            <div
              role="tablist"
              class="flex flex-wrap items-center gap-1.5 rounded-box border border-base-300 bg-base-200 p-1.5"
            >
              <button
                v-for="tab in TABS"
                :key="tab.id"
                type="button"
                role="tab"
                class="btn btn-xs h-auto min-h-0 border"
                :class="activeTab === tab.id ? 'btn-primary shadow-sm' : 'btn-ghost border-transparent'"
                :aria-selected="activeTab === tab.id"
                @click="activeTab = tab.id"
              >
                {{ tab.text }}
              </button>
            </div>

            <!-- The edit buffer must survive a tab switch, so the metadata tab stays mounted. -->
            <div v-show="activeTab === 'metadata'" class="flex flex-col gap-4">
              <FieldTable :asset="asset" :policies="fieldPolicies" @review="reviewField" @edit="editSignal += 1" />
              <MetadataEditor :asset="asset" :edit-signal="editSignal" @changed="reloadAsset" @rebase="reloadAsset" />
              <div>
                <h3 class="mb-1 text-sm font-medium">所属集合</h3>
                <CollectionsPanel :asset="asset" @changed="reloadAsset" />
              </div>
            </div>

            <!-- Other panels keep their state (e.g. an open revert form) across tab switches. -->
            <KeepAlive>
              <div v-if="activeTab === 'suggestions'" class="flex flex-col gap-3">
                <ErrorNotice v-if="suggestionsUnsupported" :error="suggestionsUnsupported" title="无法读取机器建议" compact />
                <SuggestionsPanel :asset="asset" :suggestions="suggestions" @changed="reloadAsset" />
              </div>
              <HistoryPanel v-else-if="activeTab === 'history'" :asset="asset" @changed="reloadAsset" />
              <div v-else class="flex flex-col gap-2 text-xs">
                <div class="grid grid-cols-2 gap-x-4 gap-y-1">
                  <span class="text-base-content/60">创建 / 更新</span>
                  <span>{{ formatTime(asset.created_at) }} · {{ formatTime(asset.updated_at) }}</span>
                  <span class="text-base-content/60">位置</span>
                  <span class="break-all">{{ asset.placement.path }}</span>
                  <span class="text-base-content/60">源文件</span>
                  <span>{{ version?.technical_facts.source_width }}×{{ version?.technical_facts.source_height }} · {{ version?.technical_facts.mime }} · {{ formatBytes(version?.technical_facts.size_bytes) }}</span>
                  <span class="text-base-content/60">透明像素</span>
                  <span>{{ version?.technical_facts.transparent_pixel_count }} / {{ version?.technical_facts.total_pixel_count }}</span>
                  <span class="text-base-content/60">SHA-256</span>
                  <span class="font-mono break-all">{{ version?.technical_facts.sha256 }}</span>
                  <span class="text-base-content/60">文件引用</span>
                  <span class="break-all">{{ version?.file_refs.map((ref) => `${ref.role}${ref.ordinal ? `#${ref.ordinal}` : ""}:${ref.name}`).join("、") }}</span>
                  <span class="text-base-content/60">帧结构</span>
                  <span>
                    {{ label(FRAME_MODE_LABELS, version?.frame_map.mode) }} · {{ version?.frame_structure_summary.slot_count }} 槽（{{ version?.frame_structure_summary.empty_slot_count }} 空槽）·
                    <template v-if="version?.frame_structure_summary.cell_width">{{ version.frame_structure_summary.cell_width }}×{{ version.frame_structure_summary.cell_height }}</template>
                  </span>
                  <span class="text-base-content/60">序列</span>
                  <span class="break-all">{{ version?.sequences.map((sequence) => `${sequence.name}(${sequence.frames.length}帧${sequence.fps ? ` ${sequence.fps}fps` : ""}${sequence.loop ? " 循环" : ""})`).join("、") || "无" }}</span>
                </div>
                <JsonDetails :value="asset" label="查看完整资产 JSON" />
              </div>
            </KeepAlive>
          </template>
        </template>
      </div>
    </section>
  </div>
</template>
