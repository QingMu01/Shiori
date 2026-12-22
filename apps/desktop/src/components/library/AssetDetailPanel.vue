<script setup lang="ts">
import { computed, ref, watch } from "vue";

import AssetContentActions from "../AssetContentActions.vue";
import AssetPreviewPanel from "../AssetPreviewPanel.vue";
import Badge from "../Badge.vue";
import CollectionsPanel from "../CollectionsPanel.vue";
import ErrorNotice from "../ErrorNotice.vue";
import FieldTable from "../FieldTable.vue";
import HistoryPanel from "../HistoryPanel.vue";
import JsonDetails from "../JsonDetails.vue";
import MetadataEditor from "../MetadataEditor.vue";
import SuggestionsPanel from "../SuggestionsPanel.vue";
import { useLoader } from "../../composables/useLoader.ts";
import { api } from "../../core/api.ts";
import { formatBytes, formatTime, jsonText, shortId } from "../../core/format.ts";
import {
  ASSET_CLASS_LABELS,
  FIELD_LABELS,
  FRAME_MODE_LABELS,
  LIFECYCLE_LABELS,
  RELATION_LABELS,
  label,
} from "../../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  AssetsGetResult,
  AssetView,
  FieldPolicy,
  MachineSuggestions,
} from "../../core/types.ts";
import { events } from "../../stores/events.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const props = withDefaults(
  defineProps<{
    assetId: string | null;
    /** Bumped by the parent after a bulk action so the open asset is re-read. */
    refreshSignal?: number;
  }>(),
  { refreshSignal: 0 },
);

const emit = defineEmits<{ changed: []; openAsset: [assetId: string] }>();

type Tab = "metadata" | "suggestions" | "history" | "technical";
const TABS: readonly { id: Tab; text: string }[] = [
  { id: "metadata", text: "字段与编辑" },
  { id: "suggestions", text: "机器建议" },
  { id: "history", text: "修订历史" },
  { id: "technical", text: "技术信息" },
];

const asset = ref<AssetView | null>(null);
const suggestions = ref<MachineSuggestions | null>(null);
const assetError = ref<ApiError | null>(null);
const assetLoader = useLoader();
const suggestionsUnsupported = ref<ApiError | null>(null);
const fieldPolicies = ref<FieldPolicy[] | null>(null);
const activeTab = ref<Tab>("metadata");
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
    if (
      error.code === "invalid_request" &&
      error.details.field === "include_suggestions" &&
      error.details.reason === "unknown_field"
    ) {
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
  const id = props.assetId;
  if (!id) return;
  assetError.value = null;
  const outcome = await assetLoader.run(() => fetchAsset(id));
  if (!outcome || id !== props.assetId) return;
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

watch(
  () => props.assetId,
  async (assetId) => {
    asset.value = null;
    suggestions.value = null;
    assetError.value = null;
    suggestionsUnsupported.value = null;
    assetLoader.error.value = null;
    activeTab.value = "metadata";
    if (!assetId) return;
    await reloadAsset();
    if (fieldPolicies.value === null) await loadFieldPolicies();
  },
  { immediate: true },
);

watch(
  () => events.assets,
  () => {
    if (props.assetId) void reloadAsset();
  },
);

watch(
  () => props.refreshSignal,
  () => {
    if (props.assetId) void reloadAsset();
  },
);

function onDetailChanged(): void {
  void reloadAsset();
  emit("changed");
}

function openRelatedAsset(assetId: string): void {
  emit("openAsset", assetId);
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
    if (item?.ok) {
      notify({
        kind: "success",
        title: `已复核：${item.fields.map((name) => label(FIELD_LABELS, name)).join("、") || "字段"}`,
      });
    } else if (item?.error) {
      notifyError("复核失败", item.error);
    }
    await reloadAsset();
    emit("changed");
  } catch (caught) {
    notifyError("复核失败", caught);
  }
}

const version = computed(() => asset.value?.version ?? null);
const derivation = computed(() => asset.value?.derivation ?? null);
const relations = computed(() => asset.value?.metadata.fields.relations ?? []);
const LIFECYCLE_TONE = { active: "success", trashed: "warning", purged: "error" } as const;

const hasRelatedInfo = computed(() => derivation.value !== null || relations.value.length > 0);
</script>

<template>
  <div class="flex min-w-0 flex-col gap-3">
    <div v-if="!props.assetId" class="text-sm text-base-content/60">
      在结果中点击一个素材，查看预览、字段、机器建议与修订历史。
    </div>
    <template v-else>
      <div v-if="assetLoader.loading.value && !asset" class="flex items-center gap-2 text-sm text-base-content/60">
        <span class="loading loading-spinner loading-sm"></span>
        正在读取素材…
      </div>
      <ErrorNotice v-if="assetLoader.error.value" :error="assetLoader.error.value" title="无法读取素材" />
      <ErrorNotice v-else-if="assetError" :error="assetError" title="无法读取素材" />

      <template v-if="asset">
        <div class="flex flex-col gap-1">
          <div class="flex items-start justify-between gap-2">
            <div class="min-w-0">
              <div class="break-words text-base font-semibold">{{ asset.metadata.fields.title || "（无标题）" }}</div>
              <div class="font-mono text-xs break-all text-base-content/60">{{ asset.asset_id }}</div>
            </div>
            <div class="flex shrink-0 items-center gap-1">
              <span v-if="assetLoader.loading.value" class="loading loading-spinner loading-xs"></span>
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="assetLoader.loading.value"
                @click="reloadAsset"
              >
                刷新
              </button>
            </div>
          </div>
          <div class="flex flex-wrap items-center gap-1 text-xs">
            <Badge :text="label(ASSET_CLASS_LABELS, asset.asset_class)" tone="ghost" />
            <Badge
              :text="label(LIFECYCLE_LABELS, asset.lifecycle.status)"
              :tone="LIFECYCLE_TONE[asset.lifecycle.status] ?? 'neutral'"
            />
            <Badge :text="`修订 ${asset.metadata_revision}`" tone="primary" />
            <span class="text-base-content/60">
              版本 v{{ version?.version_number }}（{{ version?.origin }}）· {{ shortId(asset.current_version_id) }}
            </span>
          </div>
          <div v-if="asset.lifecycle.status !== 'active'" class="text-xs text-warning">
            资产不在活跃状态：元数据与内容写入会被 Core 拒绝，只能查看；可在「回收站」中恢复。
          </div>
        </div>

        <details v-if="hasRelatedInfo" class="rounded border border-base-300 p-2 text-xs">
          <summary class="cursor-pointer text-sm font-medium">来源与派生</summary>
          <div class="mt-2 flex flex-col gap-2">
            <template v-if="derivation">
              <div class="break-words">
                派生自资产
                <button
                  type="button"
                  class="link link-hover font-mono"
                  :title="derivation.source_asset_id"
                  @click="openRelatedAsset(derivation.source_asset_id)"
                >
                  {{ shortId(derivation.source_asset_id) }}
                </button>
                的来源版本 <span class="font-mono">{{ shortId(derivation.source_version_id) }}</span>
              </div>
              <div class="break-all font-mono text-base-content/70">
                selection: {{ jsonText(derivation.selection) }}
              </div>
              <div class="break-words">
                处理器 {{ derivation.processor.id }} v{{ derivation.processor.version }} ·
                {{ formatTime(derivation.created_at) }}
                <template v-if="derivation.source_delivery_id">
                  · 来源交付 <span class="font-mono">{{ shortId(derivation.source_delivery_id) }}</span>
                  项 {{ derivation.source_delivery_item_index ?? "—" }}
                </template>
              </div>
            </template>
            <div v-if="relations.length > 0" class="flex flex-col gap-1">
              <div class="text-base-content/60">资产关系：</div>
              <div class="flex flex-wrap items-center gap-1.5">
                <span v-for="relation in relations" :key="`${relation.kind}:${relation.asset_id}`" class="flex items-center gap-1">
                  <Badge :text="label(RELATION_LABELS, relation.kind)" tone="ghost" />
                  <button
                    type="button"
                    class="link link-hover font-mono"
                    :title="relation.asset_id"
                    @click="openRelatedAsset(relation.asset_id)"
                  >
                    {{ shortId(relation.asset_id) }}
                  </button>
                </span>
              </div>
            </div>
          </div>
        </details>

        <AssetContentActions :asset="asset" @changed="onDetailChanged" />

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
          <MetadataEditor
            :asset="asset"
            :edit-signal="editSignal"
            @changed="onDetailChanged"
            @rebase="reloadAsset"
          />
          <div>
            <h3 class="mb-1 text-sm font-medium">所属集合</h3>
            <CollectionsPanel :asset="asset" @changed="onDetailChanged" />
          </div>
        </div>

        <!-- Other panels keep their state (e.g. an open revert form) across tab switches. -->
        <KeepAlive>
          <div v-if="activeTab === 'suggestions'" class="flex flex-col gap-3">
            <ErrorNotice
              v-if="suggestionsUnsupported"
              :error="suggestionsUnsupported"
              title="无法读取机器建议"
              compact
            />
            <SuggestionsPanel :asset="asset" :suggestions="suggestions" @changed="onDetailChanged" />
          </div>
          <HistoryPanel v-else-if="activeTab === 'history'" :asset="asset" @changed="onDetailChanged" />
          <div v-else class="flex min-w-0 flex-col gap-2 text-xs">
            <div class="grid grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-[auto_minmax(0,1fr)]">
              <span class="text-base-content/60">创建 / 更新</span>
              <span class="break-words">{{ formatTime(asset.created_at) }} · {{ formatTime(asset.updated_at) }}</span>
              <span class="text-base-content/60">位置</span>
              <span class="break-all">{{ asset.placement.path }}</span>
              <span class="text-base-content/60">源文件</span>
              <span class="break-words">
                {{ version?.technical_facts.source_width }}×{{ version?.technical_facts.source_height }} ·
                {{ version?.technical_facts.mime }} · {{ formatBytes(version?.technical_facts.size_bytes) }}
              </span>
              <span class="text-base-content/60">透明像素</span>
              <span>{{ version?.technical_facts.transparent_pixel_count }} / {{ version?.technical_facts.total_pixel_count }}</span>
              <span class="text-base-content/60">SHA-256</span>
              <span class="font-mono break-all">{{ version?.technical_facts.sha256 }}</span>
              <span class="text-base-content/60">文件引用</span>
              <span class="break-all">
                {{
                  version?.file_refs
                    .map((item) => `${item.role}${item.ordinal ? `#${item.ordinal}` : ""}:${item.name}`)
                    .join("、")
                }}
              </span>
              <span class="text-base-content/60">帧结构</span>
              <span class="break-words">
                {{ label(FRAME_MODE_LABELS, version?.frame_map.mode) }} ·
                {{ version?.frame_structure_summary.slot_count }} 槽（{{ version?.frame_structure_summary.empty_slot_count }} 空槽）·
                <template v-if="version?.frame_structure_summary.cell_width">
                  {{ version.frame_structure_summary.cell_width }}×{{ version.frame_structure_summary.cell_height }}
                </template>
              </span>
              <span class="text-base-content/60">序列</span>
              <span class="break-all">
                {{
                  version?.sequences
                    .map(
                      (item) =>
                        `${item.name}(${item.frames.length}帧${item.fps ? ` ${item.fps}fps` : ""}${item.loop ? " 循环" : ""})`,
                    )
                    .join("、") || "无"
                }}
              </span>
            </div>
            <JsonDetails :value="asset" label="查看完整资产 JSON" />
          </div>
        </KeepAlive>
      </template>
    </template>
  </div>
</template>
