<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import AssetPickerGrid from "../components/library/AssetPickerGrid.vue";
import Badge from "../components/ui/Badge.vue";
import ConfirmDialog from "../components/ui/ConfirmDialog.vue";
import ErrorNotice from "../components/ui/ErrorNotice.vue";
import JsonDetails from "../components/ui/JsonDetails.vue";
import { structuredParams, useAssetSearch } from "../composables/useAssetSearch.ts";
import { api } from "../core/api.ts";
import { formatTime } from "../core/format.ts";
import { newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type { ApiError, CollectionOperationResult, CollectionView } from "../core/types/index.ts";
import { collections, loadCollections } from "../stores/collections.ts";
import { events } from "../stores/events.ts";
import { openAsset } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";

const selectedId = ref<string | null>(null);
const busy = ref(false);
const deleteTarget = ref<CollectionView | null>(null);
const operationLog = ref<{ at: string; op: CollectionOperationResult }[]>([]);

const selected = computed(() => collections.items.find((item) => item.collection_id === selectedId.value) ?? null);

const createForm = reactive({ name: "", description: "" });
const createError = ref<ApiError | null>(null);
const renameForm = reactive({ name: "", description: "", useExpectedRevision: true });
const renameError = ref<ApiError | null>(null);

// --- membership -------------------------------------------------------------

const memberQuery = ref("");
const memberLimit = ref("24");
const members = useAssetSearch();
const selectedMembers = ref<string[]>([]);

const candidateQuery = ref("");
const candidateClass = ref("");
const candidateLimit = ref("24");
const candidates = useAssetSearch();
const selectedCandidates = ref<string[]>([]);

async function loadMembers(): Promise<void> {
  if (!selected.value) return;
  selectedMembers.value = [];
  const filters: Record<string, unknown> = { collection_ids: [selected.value.collection_id] };
  await members.search(structuredParams(filters, memberQuery.value, Number(memberLimit.value) || 24));
}

async function loadCandidates(): Promise<void> {
  const filters: Record<string, unknown> = {};
  if (candidateClass.value) filters.asset_class = candidateClass.value;
  selectedCandidates.value = [];
  await candidates.search(structuredParams(filters, candidateQuery.value, Number(candidateLimit.value) || 24));
}

watch(selectedId, () => {
  members.clear();
  candidates.clear();
  memberQuery.value = "";
  candidateQuery.value = "";
  if (selected.value) {
    renameForm.name = selected.value.name;
    renameForm.description = selected.value.description ?? "";
    renameForm.useExpectedRevision = true;
    renameError.value = null;
  }
});

// --- operations ------------------------------------------------------------

function chunk<T>(items: T[], size: number): T[][] {
  const chunks: T[][] = [];
  for (let index = 0; index < items.length; index += size) chunks.push(items.slice(index, index + size));
  return chunks;
}

/** Runs `collections.update` and reports every operation back to the operator. */
async function update(operations: Record<string, unknown>[], successTitle: string): Promise<CollectionOperationResult[]> {
  busy.value = true;
  try {
    const result = await api.collectionsUpdate({ operations }, newIdempotencyKey("collections.update"));
    for (const operation of result.operations) operationLog.value.unshift({ at: new Date().toISOString(), op: operation });
    notify({ kind: result.status === "failed" ? "warning" : "success", title: `${successTitle}：${result.status}` });
    await loadCollections(true);
    if (selected.value) await loadMembers();
    return result.operations;
  } catch (caught) {
    notifyError(`${successTitle}失败`, caught);
    return [];
  } finally {
    busy.value = false;
  }
}

async function create(): Promise<void> {
  createError.value = null;
  const operations: Record<string, unknown>[] = [{ op: "create", name: createForm.name.trim() }];
  if (createForm.description) operations[0].description = createForm.description;
  const results = await update(operations, "创建集合");
  const first = results[0];
  if (first?.ok) {
    createForm.name = "";
    createForm.description = "";
    if (first.collection_id) selectedId.value = first.collection_id;
  } else {
    createError.value = first?.error ?? null;
  }
}

async function rename(): Promise<void> {
  const current = selected.value;
  if (!current) return;
  renameError.value = null;
  const operation: Record<string, unknown> = { op: "rename", collection_id: current.collection_id };
  if (renameForm.name.trim()) operation.name = renameForm.name.trim();
  if (renameForm.description.trim()) operation.description = renameForm.description.trim();
  if (renameForm.useExpectedRevision) operation.expected_revision = current.revision;
  if (!("name" in operation) && !("description" in operation)) {
    renameError.value = normalizeError(new Error("名称与描述至少填写一项。"));
    return;
  }
  const results = await update([operation], "重命名集合");
  const first = results[0];
  if (!first?.ok) renameError.value = first?.error ?? null;
}

async function removeConfirmed(): Promise<void> {
  const current = deleteTarget.value;
  deleteTarget.value = null;
  if (!current) return;
  const operation: Record<string, unknown> = { op: "delete", collection_id: current.collection_id, expected_revision: current.revision };
  const results = await update([operation], "删除集合");
  if (results[0]?.ok) selectedId.value = null;
}

async function removeSelected(): Promise<void> {
  const current = selected.value;
  if (!current || selectedMembers.value.length === 0) return;
  const ids = [...selectedMembers.value];
  // One operation may carry at most 100 assets; results stay per asset.
  const operations = chunk(ids, 100).map((assetIds) => ({ op: "remove_members", collection_id: current.collection_id, asset_ids: assetIds }));
  await update(operations, `移除 ${ids.length} 个成员`);
}

async function addSelected(): Promise<void> {
  const current = selected.value;
  if (!current || selectedCandidates.value.length === 0) return;
  const ids = [...selectedCandidates.value];
  const operations = chunk(ids, 100).map((assetIds) => ({ op: "add_members", collection_id: current.collection_id, asset_ids: assetIds }));
  const results = await update(operations, `加入 ${ids.length} 个成员`);
  if (results.some((operation) => operation.ok)) await loadCandidates();
}

async function removeOne(assetId: string): Promise<void> {
  const current = selected.value;
  if (!current) return;
  await update([{ op: "remove_members", collection_id: current.collection_id, asset_ids: [assetId] }], "移除成员");
}

function opSummary(op: CollectionOperationResult): string {
  const parts = [
    op.added?.length ? `新增 ${op.added.length}` : "",
    op.removed?.length ? `移除 ${op.removed.length}` : "",
    op.unchanged?.length ? `无变化 ${op.unchanged.length}` : "",
    op.failed?.length ? `失败 ${op.failed.length}` : "",
  ].filter((part) => part !== "");
  return parts.join(" · ") || "—";
}

onMounted(async () => {
  await loadCollections();
  if (collections.items.length > 0 && !selected.value) selectedId.value = collections.items[0].collection_id;
});

// Membership changes elsewhere (MCP sessions, organize view) arrive as events.
watch(
  () => events.collections,
  () => {
    if (selected.value && members.params.value) void loadMembers();
  },
);
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,22rem)_minmax(0,1fr)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">集合</h2>
        <ErrorNotice v-if="collections.error" :error="collections.error" title="读取集合失败" />
        <ul class="menu w-full gap-0.5 p-0 text-sm">
          <li v-for="item in collections.items" :key="item.collection_id">
            <button
              type="button"
              class="justify-between"
              :class="{ 'menu-active': item.collection_id === selectedId }"
              @click="selectedId = item.collection_id"
            >
              <span class="flex flex-col items-start">
                <span>{{ item.name }}</span>
                <span v-if="item.description" class="text-xs text-base-content/60">{{ item.description }}</span>
              </span>
              <span class="text-xs text-base-content/60">{{ item.member_count }} 个成员 · 修订 {{ item.revision }}</span>
            </button>
          </li>
          <li v-if="collections.items.length === 0" class="p-2 text-base-content/60">还没有集合。</li>
        </ul>
        <form class="flex flex-col gap-2 border-t border-base-300 pt-3" @submit.prevent="create">
          <div class="text-sm font-medium">新建集合</div>
          <input v-model="createForm.name" class="input input-sm" placeholder="名称（必填）" />
          <textarea v-model="createForm.description" class="textarea textarea-sm" rows="2" placeholder="描述（可选）" />
          <ErrorNotice v-if="createError" :error="createError" compact />
          <button type="submit" class="btn btn-primary btn-sm" :disabled="busy">创建</button>
        </form>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-4">
        <div v-if="!selected" class="text-sm text-base-content/60">选择或创建一个集合以管理名称、描述与成员。</div>
        <template v-else>
          <div class="flex items-start justify-between gap-2">
            <div>
              <h2 class="card-title text-base">{{ selected.name }}</h2>
              <div class="font-mono text-xs text-base-content/60">
                {{ selected.collection_id }} · 修订 {{ selected.revision }} · 更新于 {{ formatTime(selected.updated_at) }}
              </div>
            </div>
            <Badge :text="`${selected.member_count} 个活跃成员`" tone="primary" />
            <button type="button" class="btn btn-outline btn-error btn-sm" :disabled="busy" @click="deleteTarget = selected">
              删除集合
            </button>
          </div>

          <div class="grid gap-6 lg:grid-cols-2">
            <form class="flex flex-col gap-2 text-sm" @submit.prevent="rename">
              <div class="font-medium">名称与描述</div>
              <input v-model="renameForm.name" class="input input-sm" placeholder="名称" />
              <textarea v-model="renameForm.description" class="textarea textarea-sm" rows="2" placeholder="描述" />
              <label class="flex items-center gap-2 text-xs">
                <input v-model="renameForm.useExpectedRevision" type="checkbox" class="checkbox checkbox-xs" />
                校验集合修订（expected_revision）
              </label>
              <ErrorNotice v-if="renameError" :error="renameError" compact />
              <button type="submit" class="btn btn-sm" :disabled="busy">保存</button>
            </form>

            <div class="flex flex-col gap-2 text-sm">
              <div class="font-medium">添加成员</div>
              <div class="text-xs text-base-content/60">搜索活跃资产（不属于本集合的也可以选中；已是成员的会被 Core 记为无变化）。</div>
              <form class="flex items-center gap-2" @submit.prevent="loadCandidates">
                <input v-model="candidateQuery" class="input input-sm flex-1" placeholder="查询" />
                <select v-model="candidateClass" class="select select-sm">
                  <option value="">全部类型</option>
                  <option value="static_image">静态图</option>
                  <option value="frame_sequence">帧序列</option>
                </select>
                <button type="submit" class="btn btn-sm">搜索</button>
              </form>
              <ErrorNotice v-if="candidates.error.value" :error="candidates.error.value" compact />
              <AssetPickerGrid
                v-model="selectedCandidates"
                :cards="candidates.result.value?.items ?? []"
                :loading="candidates.loading.value"
                empty-text="先搜索要加入的资产。"
                @open="openAsset"
              />
              <div class="flex items-center gap-2">
                <button type="button" class="btn btn-primary btn-sm" :disabled="busy || selectedCandidates.length === 0" @click="addSelected">
                  加入所选（{{ selectedCandidates.length }}）
                </button>
                <span v-if="candidates.result.value?.has_more" class="text-xs">
                  <button type="button" class="link link-hover" @click="candidates.nextPage">下一页</button>
                </span>
              </div>
            </div>
          </div>

          <div class="flex flex-col gap-2 border-t border-base-300 pt-4 text-sm">
            <div class="font-medium">当前成员</div>
            <form class="flex items-center gap-2" @submit.prevent="loadMembers">
              <input v-model="memberQuery" class="input input-sm flex-1" placeholder="在本集合内查询" />
              <button type="submit" class="btn btn-sm">查询</button>
              <button type="button" class="btn btn-outline btn-error btn-sm" :disabled="busy || selectedMembers.length === 0" @click="removeSelected">
                移除所选（{{ selectedMembers.length }}）
              </button>
            </form>
            <ErrorNotice v-if="members.error.value" :error="members.error.value" compact />
            <AssetPickerGrid
              v-model="selectedMembers"
              :cards="members.result.value?.items ?? []"
              :loading="members.loading.value"
              empty-text="该集合没有成员。"
              @open="openAsset"
            />
            <div v-if="members.result.value?.has_more" class="text-xs">
              <button type="button" class="link link-hover" @click="members.nextPage">下一页</button>
            </div>
            <div v-for="card in members.result.value?.items ?? []" :key="card.asset_id" class="flex items-center justify-between gap-2 text-xs">
              <span class="min-w-0 truncate">{{ card.title || card.asset_id }}</span>
              <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="removeOne(card.asset_id)">移除</button>
            </div>
          </div>

          <div v-if="operationLog.length > 0" class="flex flex-col gap-2 border-t border-base-300 pt-4 text-sm">
            <div class="font-medium">操作结果</div>
            <div v-for="entry in operationLog" :key="entry.at + entry.op.index" class="rounded bg-base-200 p-2">
              <div class="flex flex-wrap items-center gap-2 text-xs">
                <Badge :text="entry.op.op" tone="ghost" />
                <Badge :text="entry.op.status" :tone="entry.op.ok ? 'success' : 'error'" />
                <span>{{ opSummary(entry.op) }}</span>
                <span v-if="entry.op.revision !== undefined" class="text-base-content/60">集合修订 {{ entry.op.revision }}</span>
                <span class="text-base-content/60">{{ formatTime(entry.at) }}</span>
              </div>
              <ErrorNotice v-if="entry.op.error" :error="entry.op.error" compact />
              <ul v-if="entry.op.failed?.length" class="mt-1 flex flex-col gap-0.5 text-xs">
                <li v-for="failure in entry.op.failed" :key="failure.asset_id" class="break-words">
                  <span class="font-mono">{{ failure.asset_id }}</span>
                  <span class="text-error">{{ failure.error.code }}{{ failure.error.details.reason ? ` / ${failure.error.details.reason}` : "" }}</span>
                  {{ failure.error.message }}
                </li>
              </ul>
              <JsonDetails :value="entry.op" label="逐资产结果" />
            </div>
          </div>
        </template>
      </div>
    </section>

    <ConfirmDialog
      :open="deleteTarget !== null"
      title="删除集合"
      :message="`将删除集合“${deleteTarget?.name ?? ''}”及其全部成员关系（不删除资产本身）。每个受影响的资产会写入一条元数据修订。确定删除吗？`"
      confirm-label="删除"
      danger
      :busy="busy"
      @confirm="removeConfirmed"
      @cancel="deleteTarget = null"
    />
  </div>
</template>
