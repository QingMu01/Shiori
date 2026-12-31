<script setup lang="ts">
import { computed, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import EmptyState from "../ui/EmptyState.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import {
  hubCoverageSummary,
  hubLibraryTitle,
  hubSearchNoteLabel,
  hubSourceLabel,
  searchWorkspace,
  type HubSearchItem,
  type HubSearchResult,
} from "../../core/shell/hub.ts";
import { shortId } from "../../core/format.ts";
import { makeError, normalizeError } from "../../core/transport.ts";
import type { ApiError } from "../../core/types/index.ts";
import { resolveWorkspaceSearchTarget } from "../../core/workspace.ts";
import { connection } from "../../stores/connection.ts";
import { abortBlockingLibraryWork, librarySwitchBlockReason } from "../../stores/librarySwitchGuard.ts";
import { openAsset } from "../../stores/navigation.ts";
import {
  activeWorkspace,
  refreshWorkspaceStatus,
  selectWorkspaceLibrary,
  workspace,
  workspaceMembers,
} from "../../stores/workspace.ts";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ close: [] }>();

const query = ref("");
const limit = ref(20);
const searchAll = ref(false);
const selectedAliases = ref<string[]>([]);
const result = ref<HubSearchResult | null>(null);
const searching = ref(false);
const searchError = ref<ApiError | null>(null);
const routeError = ref<ApiError | null>(null);
const pendingRoute = ref<{ item: HubSearchItem; reason: string } | null>(null);
let searchSequence = 0;

const members = computed(() => workspaceMembers.value);
const activeLibraryId = computed(() => connection.activeLibraryId);
const defaultAlias = computed(() => {
  const record = activeWorkspace.value;
  if (record) return record.default_library;
  return members.value.find((member) => member.default)?.alias ?? members.value[0]?.alias ?? "";
});
const workspaceTitle = computed(() => {
  const record = activeWorkspace.value;
  if (!record) return "未选择工作区";
  return record.name && record.name !== record.id ? `${record.name}（${record.id}）` : record.id;
});

function initializeSelection(): void {
  const fallback = defaultAlias.value;
  const aliases = new Set(members.value.map((member) => member.alias));
  selectedAliases.value = fallback && aliases.has(fallback) ? [fallback] : fallback ? [fallback] : [];
  searchAll.value = false;
}

function toggleAlias(alias: string): void {
  if (selectedAliases.value.includes(alias)) {
    selectedAliases.value = selectedAliases.value.filter((item) => item !== alias);
  } else {
    selectedAliases.value = [...selectedAliases.value, alias];
  }
}

function selectOnlyDefault(): void {
  searchAll.value = false;
  selectedAliases.value = defaultAlias.value ? [defaultAlias.value] : [];
}

function selectAllMembers(): void {
  searchAll.value = true;
  selectedAliases.value = members.value.map((member) => member.alias);
}

watch(
  () => props.open,
  (isOpen) => {
    if (!isOpen) return;
    result.value = null;
    searchError.value = null;
    routeError.value = null;
    query.value = "";
    initializeSelection();
    if (workspace.activeWorkspaceId) void refreshWorkspaceStatus(workspace.activeWorkspaceId);
  },
  { immediate: true },
);

watch(
  () => workspace.activeWorkspaceId,
  () => {
    result.value = null;
    searchError.value = null;
    routeError.value = null;
    initializeSelection();
  },
);

watch(members, () => {
  const valid = new Set(members.value.map((member) => member.alias));
  selectedAliases.value = selectedAliases.value.filter((alias) => valid.has(alias));
});

function validateSelection(): ApiError | null {
  if (!workspace.activeWorkspaceId) {
    return makeError("invalid_request", "请先进入一个工作区。", {
      field: "workspace_id",
      reason: "workspace_required",
    });
  }
  if (!searchAll.value && selectedAliases.value.length === 0) {
    return makeError("invalid_request", "请至少选择一个成员素材库，或勾选搜索全部成员库。", {
      field: "libraries",
      reason: "empty_selection",
    });
  }
  return null;
}

async function runSearch(cursor?: string): Promise<void> {
  const validation = validateSelection();
  if (validation) {
    searchError.value = validation;
    return;
  }
  const workspaceId = workspace.activeWorkspaceId;
  if (!workspaceId) return;
  const current = ++searchSequence;
  searching.value = true;
  searchError.value = null;
  routeError.value = null;
  try {
    const outcome = await searchWorkspace({
      workspaceId,
      query: query.value.trim(),
      libraries: searchAll.value ? undefined : [...selectedAliases.value],
      limit: limit.value,
      cursor,
    });
    if (current !== searchSequence) return;
    result.value = outcome;
  } catch (caught) {
    if (current !== searchSequence) return;
    searchError.value = normalizeError(caught);
  } finally {
    if (current === searchSequence) searching.value = false;
  }
}

async function nextPage(): Promise<void> {
  if (!result.value?.next_cursor || searching.value) return;
  await runSearch(result.value.next_cursor);
}

async function navigateToItem(item: HubSearchItem): Promise<void> {
  routeError.value = null;
  const workspaceId = workspace.activeWorkspaceId;
  if (!workspaceId) return;
  const target =
    resolveWorkspaceSearchTarget(workspace.status, item.library_id) ??
    members.value.find((member) => member.library_id === item.library_id || member.alias === item.library_alias) ??
    null;
  if (!target) {
    routeError.value = makeError("not_found", `所属素材库 ${item.library_alias} 不在当前工作区中。`, {
      reason: "library_not_found",
      library_alias: item.library_alias,
      library_id: item.library_id,
    });
    return;
  }
  if (connection.activeLibraryId !== target.library_id || !connection.server) {
    const reason = librarySwitchBlockReason();
    if (reason) {
      pendingRoute.value = { item, reason };
      return;
    }
    const switched = await selectWorkspaceLibrary(target.library_id);
    if (!switched || connection.activeLibraryId !== target.library_id || !connection.server) {
      routeError.value =
        workspace.statusError ??
        makeError("conflict", `无法启动所属素材库「${target.alias}」的 Core，未打开该结果。`, {
          reason: "library_offline",
          library_alias: target.alias,
          library_id: target.library_id,
        });
      return;
    }
  }
  openAsset(item.asset_id, target.library_id);
  emit("close");
}

async function confirmPendingRoute(): Promise<void> {
  const pending = pendingRoute.value;
  pendingRoute.value = null;
  if (!pending) return;
  abortBlockingLibraryWork();
  await navigateToItem(pending.item);
}

function close(): void {
  if (searching.value) return;
  emit("close");
}
</script>

<template>
  <dialog class="modal" :class="{ 'modal-open': open }" aria-label="工作区跨库检索">
    <div class="modal-box flex max-h-[90vh] max-w-4xl flex-col overflow-hidden">
      <div class="flex items-start justify-between gap-2">
        <div class="min-w-0">
          <h3 class="text-lg font-semibold">工作区跨库检索（只读）</h3>
          <p class="mt-1 text-xs text-base-content/60">
            工作区：<span class="font-medium text-base-content">{{ workspaceTitle }}</span>；
            各库由自己的 Core 校验权限、生命周期与召回；结果按来源库归属并标记去重来源。
            点击结果会先切换到所属素材库上下文，再打开资产（避免用错误活动库编辑）。
          </p>
        </div>
        <button type="button" class="btn btn-ghost btn-xs shrink-0" :disabled="searching" @click="close">关闭</button>
      </div>

      <div v-if="!workspace.activeWorkspaceId" class="mt-4">
        <EmptyState
          title="尚未进入工作区"
          description="请先在「设置 > 工作区与库」或欢迎页进入一个工作区，再执行跨库检索。"
        />
      </div>

      <template v-else>
        <div class="mt-3 flex flex-col gap-2 rounded-box border border-base-300 p-2.5 text-xs">
          <div class="flex flex-wrap items-center gap-2">
            <span class="font-medium text-base-content/80">检索范围（成员库）</span>
            <button
              type="button"
              class="btn btn-ghost btn-xs"
              :class="{ 'btn-primary': !searchAll && selectedAliases.length === 1 && selectedAliases[0] === defaultAlias }"
              @click="selectOnlyDefault"
            >
              仅默认主库（{{ defaultAlias || "—" }}）
            </button>
            <button type="button" class="btn btn-ghost btn-xs" :class="{ 'btn-primary': searchAll }" @click="selectAllMembers">
              全部成员库（{{ members.length }}）
            </button>
            <span class="ml-auto text-base-content/60">当前活动库：{{ activeLibraryId ? shortId(activeLibraryId) : "—" }}</span>
          </div>
          <div class="flex flex-wrap gap-1.5">
            <label
              v-for="member in members"
              :key="member.library_id"
              class="flex cursor-pointer items-center gap-1 rounded border border-base-300 px-1.5 py-0.5"
              :class="{ 'opacity-50': searchAll }"
            >
              <input
                type="checkbox"
                class="checkbox checkbox-xs"
                :checked="searchAll || selectedAliases.includes(member.alias)"
                :disabled="searchAll"
                @change="toggleAlias(member.alias)"
              />
              <span>{{ hubLibraryTitle({ alias: member.alias, name: member.name }) }}</span>
              <Badge :text="member.online ? '在线' : '离线'" :tone="member.online ? 'success' : 'ghost'" />
            </label>
          </div>
          <div class="text-[11px] text-base-content/60">
            工作区检索不会自动启动离线库的 Core；离线库会在覆盖说明中标注。可在「工作区与库」中手动启动。
          </div>
        </div>

        <form class="mt-3 flex flex-wrap items-end gap-2" @submit.prevent="runSearch()">
          <label class="flex min-w-48 flex-1 flex-col gap-1 text-xs">
            <span class="text-base-content/70">查询</span>
            <input
              v-model="query"
              type="search"
              class="input input-sm input-bordered w-full"
              placeholder="描述要找的素材"
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span class="text-base-content/70">结果上限</span>
            <select v-model.number="limit" class="select select-sm select-bordered">
              <option :value="10">10</option>
              <option :value="20">20</option>
              <option :value="50">50</option>
            </select>
          </label>
          <button type="submit" class="btn btn-sm btn-primary" :disabled="searching">
            <span v-if="searching" class="loading loading-spinner loading-xs"></span>
            {{ searching ? "检索中…" : "跨库检索" }}
          </button>
        </form>

        <div class="mt-3 min-h-0 flex-1 overflow-auto">
          <ErrorNotice v-if="searchError" :error="searchError" title="跨库检索失败" />
          <ErrorNotice v-if="routeError" :error="routeError" title="无法打开所属库结果" compact />

          <template v-if="result">
            <div class="mb-2 flex flex-wrap items-center gap-2 text-xs">
              <Badge
                :text="hubCoverageSummary(result.coverage)"
                :tone="result.coverage.partial ? 'warning' : 'success'"
              />
              <Badge v-if="result.truncated" text="结果被截断" tone="warning" />
              <span v-for="note in result.notes" :key="note" class="text-base-content/60">
                {{ hubSearchNoteLabel(note) }}
              </span>
            </div>
            <div
              v-for="library in result.coverage.libraries.filter((item) => !item.online)"
              :key="library.library_id"
              class="mb-2 rounded-box border border-warning/40 bg-warning/5 px-3 py-1.5 text-xs"
            >
              离线库 {{ hubSourceLabel(library) }}：
              {{ library.error ?? library.error_code ?? "不可用" }}
            </div>
            <EmptyState
              v-if="result.items.length === 0"
              title="没有找到匹配素材"
              description="检查离线库覆盖说明，或调整查询词与检索范围后重试。"
            />
            <div v-else class="flex flex-col gap-2">
              <article
                v-for="item in result.items"
                :key="`${item.library_id}:${item.asset_id}:${item.version_id}`"
                class="min-w-0 cursor-pointer rounded-box border border-base-300 p-3 hover:border-primary"
                role="button"
                tabindex="0"
                @click="navigateToItem(item)"
                @keydown.enter.prevent="navigateToItem(item)"
              >
                <div class="flex min-w-0 flex-wrap items-center gap-2">
                  <span class="font-mono text-xs text-base-content/60">#{{ item.rank }}</span>
                  <Badge :text="hubSourceLabel(item)" tone="primary" />
                  <span class="min-w-0 flex-1 truncate text-sm font-medium">{{ item.title || item.asset_id }}</span>
                  <span class="text-xs text-base-content/60">
                    {{ item.library_alias }} · {{ shortId(item.asset_id) }} · v{{ shortId(item.version_id) }}
                  </span>
                  <span class="badge badge-ghost badge-sm font-mono">score {{ item.score.toFixed(4) }}</span>
                </div>
                <p v-if="item.summary" class="mt-1 line-clamp-2 text-xs text-base-content/70">{{ item.summary }}</p>
                <div class="mt-1 flex flex-wrap items-center gap-1 text-xs text-base-content/60">
                  <span v-if="item.facts?.source_width && item.facts?.source_height">
                    {{ item.facts.source_width }}×{{ item.facts.source_height }}
                  </span>
                  <span v-for="tag in item.tags ?? []" :key="tag" class="badge badge-outline badge-xs">{{ tag }}</span>
                  <Badge v-if="item.shared_version_id" text="共享版本来源" tone="info" />
                  <Badge
                    v-if="item.duplicate_sources.length > 0"
                    :text="`另有 ${item.duplicate_sources.length} 个同内容来源`"
                    tone="neutral"
                  />
                </div>
                <ul v-if="item.duplicate_sources.length > 0" class="mt-1 flex flex-col gap-0.5 text-xs text-base-content/70">
                  <li v-for="duplicate in item.duplicate_sources" :key="`${duplicate.library_id}:${duplicate.asset_id}`">
                    来源库 {{ hubSourceLabel(duplicate) }}：{{ duplicate.title || duplicate.asset_id }}
                    （库内排名 {{ duplicate.rank }}，score {{ duplicate.score.toFixed(4) }}）
                  </li>
                </ul>
                <div class="mt-1.5 text-[11px] text-base-content/50">
                  点击将在所属库 <span class="font-mono">{{ item.library_alias }}</span> 中打开
                </div>
              </article>
            </div>
            <div v-if="result.has_more" class="mt-2 flex justify-center">
              <button type="button" class="btn btn-outline btn-sm" :disabled="searching" @click="nextPage">
                <span v-if="searching" class="loading loading-spinner loading-xs"></span>
                下一页
              </button>
            </div>
          </template>
          <div v-else-if="!searchError" class="py-8 text-center text-xs text-base-content/60">
            选择成员库并输入查询关键词后开始跨库检索。
          </div>
        </div>
      </template>

      <div class="modal-action mt-3">
        <button type="button" class="btn btn-ghost btn-sm" :disabled="searching" @click="close">关闭</button>
      </div>
    </div>
    <div class="modal-backdrop" @click="close"></div>

    <ConfirmDialog
      :open="pendingRoute !== null"
      title="切换素材库会中断当前导入"
      :message="
        pendingRoute
          ? `${pendingRoute.reason} 确认中止当前导入并切换到所属库打开结果吗？`
          : ''
      "
      confirm-label="中止导入并切换"
      danger
      @confirm="confirmPendingRoute"
      @cancel="pendingRoute = null"
    />
  </dialog>
</template>
