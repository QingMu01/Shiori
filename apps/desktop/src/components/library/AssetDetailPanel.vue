<script setup lang="ts">
import { computed, ref, shallowRef, watch } from "vue";

import AssetContentActions from "./AssetContentActions.vue";
import AssetMediaStage from "./AssetMediaStage.vue";
import Badge from "../ui/Badge.vue";
import CollectionsPanel from "./CollectionsPanel.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import FieldTable from "./FieldTable.vue";
import HistoryPanel from "./HistoryPanel.vue";
import JsonDetails from "../ui/JsonDetails.vue";
import MetadataEditor from "./MetadataEditor.vue";
import SuggestionsPanel from "./SuggestionsPanel.vue";
import { useLoader } from "../../composables/useLoader.ts";
import { api } from "../../core/api.ts";
import {
  assetFactRows,
  frameGeometryText,
  sequenceTimingText,
} from "../../core/assets/assetFacts.ts";
import { formatTime, jsonText, shortId } from "../../core/format.ts";
import {
  ASSET_CLASS_LABELS,
  FIELD_LABELS,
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
} from "../../core/types/index.ts";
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

type Tab = "metadata" | "suggestions" | "history" | "operations";
const TABS: readonly { id: Tab; text: string }[] = [
  { id: "metadata", text: "元数据与编辑" },
  { id: "suggestions", text: "机器建议" },
  { id: "history", text: "修订历史" },
  { id: "operations", text: "操作与交付" },
];

const asset = shallowRef<AssetView | null>(null);
const suggestions = shallowRef<MachineSuggestions | null>(null);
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
const facts = computed(() => (asset.value ? assetFactRows(asset.value) : []));
const frames = computed(() => version.value?.frame_map.frames ?? []);
const sequences = computed(() => version.value?.sequences ?? []);
const derivation = computed(() => asset.value?.derivation ?? null);
const relations = computed(() => asset.value?.metadata.fields.relations ?? []);
const tags = computed(() => asset.value?.metadata.fields.tags ?? []);
const LIFECYCLE_TONE = { active: "success", trashed: "warning", purged: "error" } as const;
const hasRelatedInfo = computed(() => derivation.value !== null || relations.value.length > 0);

function isDefaultSequence(name: string): boolean {
  const current = version.value;
  if (!current) return false;
  return name === (current.default_sequence ?? current.sequences[0]?.name);
}
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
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

      <template v-if="asset && version">
        <div class="grid min-w-0 gap-4 lg:grid-cols-[minmax(0,1.35fr)_minmax(19rem,0.85fr)]">
          <section class="flex min-w-0 flex-col gap-3">
            <AssetMediaStage :asset="asset" />
          </section>

          <div class="flex min-w-0 flex-col gap-3">
            <div class="flex flex-col gap-1.5">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <h2 class="text-lg font-semibold break-words">
                    {{ asset.metadata.fields.title || "（无标题）" }}
                  </h2>
                  <div class="font-mono text-[11px] break-all text-base-content/60">{{ asset.asset_id }}</div>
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
                  版本 v{{ version.version_number }}（{{ version.origin }}）· {{ shortId(asset.current_version_id) }}
                </span>
              </div>
              <div v-if="asset.lifecycle.status !== 'active'" class="text-xs text-warning">
                资产不在活跃状态：元数据与内容写入会被 Core 拒绝，只能查看；可在「回收站」中恢复。
              </div>
              <p
                v-if="asset.metadata.fields.summary"
                class="text-sm whitespace-pre-wrap break-words text-base-content/80"
              >
                {{ asset.metadata.fields.summary }}
              </p>
              <p
                v-if="asset.metadata.fields.description"
                class="text-xs whitespace-pre-wrap break-words text-base-content/70"
              >
                {{ asset.metadata.fields.description }}
              </p>
              <div v-if="tags.length > 0" class="flex flex-wrap gap-1">
                <span v-for="tag in tags" :key="tag" class="badge badge-ghost badge-sm">{{ tag }}</span>
              </div>
            </div>

            <section class="rounded-box border border-base-300 bg-base-100 p-3">
              <div class="mb-2 flex items-center justify-between gap-2">
                <h3 class="text-sm font-semibold">资产数据</h3>
                <span class="text-[11px] text-base-content/50">
                  {{ frames.length }} 槽 · {{ sequences.length }} 序列
                </span>
              </div>
              <dl class="grid grid-cols-1 gap-x-4 gap-y-1.5 text-xs sm:grid-cols-[auto_minmax(0,1fr)]">
                <template v-for="row in facts" :key="row.label">
                  <dt class="whitespace-nowrap text-base-content/60">{{ row.label }}</dt>
                  <dd class="min-w-0 break-words" :class="{ 'font-mono': row.mono }">{{ row.value }}</dd>
                </template>
              </dl>
            </section>

            <section
              v-if="sequences.length > 0"
              class="rounded-box border border-base-300 bg-base-100 p-3"
            >
              <h3 class="mb-2 text-sm font-semibold">播放序列</h3>
              <div class="flex flex-col gap-2">
                <div
                  v-for="sequence in sequences"
                  :key="sequence.name"
                  class="rounded border border-base-300 p-2 text-xs"
                >
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="font-medium">{{ sequence.name }}</span>
                    <Badge v-if="isDefaultSequence(sequence.name)" text="默认" tone="primary" />
                    <span class="text-base-content/60">{{ sequenceTimingText(sequence) }}</span>
                  </div>
                  <div class="mt-1 flex flex-wrap gap-1 font-mono text-[10px] text-base-content/70">
                    <span
                      v-for="(key, index) in sequence.frames"
                      :key="`${sequence.name}:${index}:${key}`"
                      class="rounded bg-base-200 px-1 py-0.5"
                    >
                      {{ index + 1 }} {{ key }}
                    </span>
                  </div>
                  <div v-if="sequence.pivot" class="mt-1 text-[10px] text-base-content/50">
                    pivot ({{ sequence.pivot.x }}, {{ sequence.pivot.y }})
                  </div>
                </div>
              </div>
            </section>

            <details v-if="frames.length > 0" class="rounded-box border border-base-300 bg-base-100 p-2 text-xs">
              <summary class="cursor-pointer font-medium">帧明细（{{ frames.length }} 槽）</summary>
              <div class="mt-2 max-h-52 overflow-auto">
                <table class="table table-xs">
                  <thead>
                    <tr>
                      <th class="w-8">#</th>
                      <th class="w-20">帧键</th>
                      <th>几何 / 来源</th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr v-for="frame in frames" :key="frame.key" :class="{ 'opacity-50': frame.empty }">
                      <td>{{ frame.index + 1 }}</td>
                      <td class="font-mono">{{ frame.key }}</td>
                      <td class="text-[10px] break-words">{{ frameGeometryText(frame) }}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </details>

            <details v-if="hasRelatedInfo" class="rounded-box border border-base-300 bg-base-100 p-2 text-xs">
              <summary class="cursor-pointer font-medium">来源与派生</summary>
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
                    <span
                      v-for="relation in relations"
                      :key="`${relation.kind}:${relation.asset_id}`"
                      class="flex items-center gap-1"
                    >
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

            <details class="rounded-box border border-base-300 bg-base-100 p-2 text-xs">
              <summary class="cursor-pointer font-medium">更多技术信息</summary>
              <div class="mt-2 grid grid-cols-1 gap-x-4 gap-y-1 sm:grid-cols-[auto_minmax(0,1fr)]">
                <span class="text-base-content/60">SHA-256</span>
                <span class="font-mono text-[10px] break-all">{{ asset.version.technical_facts.sha256 }}</span>
                <span class="text-base-content/60">文件引用</span>
                <span class="break-all">
                  {{
                    version.file_refs
                      .map((item) => `${item.role}${item.ordinal ? `#${item.ordinal}` : ""}: ${item.name}`)
                      .join("、")
                  }}
                </span>
                <span class="text-base-content/60">版本 ID</span>
                <span class="font-mono text-[10px] break-all">{{ asset.current_version_id }}</span>
              </div>
              <div class="mt-2">
                <JsonDetails :value="asset" label="查看完整资产 JSON" />
              </div>
            </details>
          </div>
        </div>

        <section class="rounded-box border border-base-300 bg-base-100">
          <div
            role="tablist"
            class="flex flex-wrap items-center gap-1.5 rounded-t-box border-b border-base-300 bg-base-200 p-1.5"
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
          <div class="p-3">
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
              <div v-else-if="activeTab === 'operations'" class="flex flex-col gap-2">
                <p class="text-xs text-base-content/60">
                  以下操作会修改资产位置、生命周期、历史版本或生成交付物。
                </p>
                <AssetContentActions :asset="asset" @changed="onDetailChanged" />
              </div>
            </KeepAlive>
          </div>
        </section>
      </template>
    </template>
  </div>
</template>
