<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import EmptyState from "../ui/EmptyState.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { useLoader } from "../../composables/useLoader.ts";
import { api } from "../../core/api.ts";
import { formatTime, shortId } from "../../core/format.ts";
import { ASSET_CLASS_LABELS, label } from "../../core/labels.ts";
import { buildTrashRestoreParams, formatPlacement, formatTrashCountdown } from "../../core/library.ts";
import { errorReason, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, LifecycleItemResult, TrashListItem } from "../../core/types/index.ts";
import { events } from "../../stores/events.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const PAGE_LIMIT = 50;

const loader = useLoader();
const items = ref<TrashListItem[]>([]);
const total = ref(0);
const hasMore = ref(false);
const nextCursor = ref<string | undefined>(undefined);
const selectedIds = ref<string[]>([]);
const loadMoreError = ref<ApiError | null>(null);
const loadingMore = ref(false);

const actionBusy = ref(false);
const restorePending = ref<string | null>(null);
const actionError = ref<ApiError | null>(null);
const itemFailures = ref<LifecycleItemResult[]>([]);

const conflictOpen = ref(false);
const conflictItems = ref<string[]>([]);
const conflictPath = ref("/");
const conflictBusy = ref(false);
const conflictError = ref<ApiError | null>(null);

const selectedSet = computed(() => new Set(selectedIds.value));
const now = ref(Date.now());
let countdownTimer: ReturnType<typeof setInterval> | null = null;
const allSelected = computed(
  () => items.value.length > 0 && items.value.every((item) => selectedSet.value.has(item.asset_id)),
);
const conflictAssetIds = computed(() =>
  itemFailures.value
    .filter((item) => item.error && errorReason(item.error) === "placement_conflict")
    .map((item) => item.asset_id),
);

function pruneSelection(): void {
  const existing = new Set(items.value.map((item) => item.asset_id));
  if (selectedIds.value.some((id) => !existing.has(id))) {
    selectedIds.value = selectedIds.value.filter((id) => existing.has(id));
  }
}

async function reload(): Promise<void> {
  const outcome = await loader.run(() => api.adminTrashList({ limit: PAGE_LIMIT }));
  if (!outcome) return;
  items.value = outcome.items;
  total.value = outcome.total;
  hasMore.value = outcome.has_more;
  nextCursor.value = outcome.next_cursor;
  loadMoreError.value = null;
  pruneSelection();
}

async function loadMore(): Promise<void> {
  if (!nextCursor.value || loadingMore.value) return;
  const cursor = nextCursor.value;
  loadingMore.value = true;
  loadMoreError.value = null;
  try {
    const outcome = await api.adminTrashList({ limit: PAGE_LIMIT, cursor });
    const known = new Set(items.value.map((item) => item.asset_id));
    items.value = [...items.value, ...outcome.items.filter((item) => !known.has(item.asset_id))];
    total.value = outcome.total;
    hasMore.value = outcome.has_more;
    nextCursor.value = outcome.next_cursor;
  } catch (caught) {
    const error = normalizeError(caught);
    if (errorReason(error) === "invalid_cursor") {
      await reload();
    } else {
      loadMoreError.value = error;
    }
  } finally {
    loadingMore.value = false;
  }
}

function toggleSelected(assetId: string): void {
  if (selectedIds.value.includes(assetId)) {
    selectedIds.value = selectedIds.value.filter((id) => id !== assetId);
  } else {
    selectedIds.value = [...selectedIds.value, assetId];
  }
}

function toggleAll(): void {
  if (allSelected.value) {
    selectedIds.value = [];
  } else {
    selectedIds.value = items.value.map((item) => item.asset_id);
  }
}

function clearSelection(): void {
  selectedIds.value = [];
}

function openConflict(ids: string[]): void {
  const unique = [...new Set(ids)];
  if (unique.length === 0) return;
  conflictItems.value = unique;
  conflictPath.value = "/";
  conflictError.value = null;
  conflictOpen.value = true;
}

function closeConflict(): void {
  if (conflictBusy.value) return;
  conflictOpen.value = false;
  conflictItems.value = [];
  conflictError.value = null;
}

async function restoreAssets(ids: string[], trigger: string): Promise<void> {
  if (actionBusy.value || ids.length === 0) return;
  actionBusy.value = true;
  restorePending.value = trigger;
  actionError.value = null;
  itemFailures.value = [];
  try {
    const outcome = await api.assetsRestore(
      buildTrashRestoreParams(ids),
      newIdempotencyKey("assets.restore"),
    );
    const failed = outcome.items.filter((item) => !item.ok);
    const succeeded = outcome.items.filter((item) => item.ok);
    if (outcome.success_count > 0) {
      const placement = succeeded[0]?.placement;
      notify({
        kind: failed.length === 0 ? "success" : "warning",
        title:
          failed.length === 0
            ? `已恢复 ${outcome.success_count} 个素材`
            : `已恢复 ${outcome.success_count} 个，${failed.length} 个失败`,
        detail: failed.length === 0 && placement ? `位置：${formatPlacement(placement)}` : undefined,
      });
      await reload();
    } else if (failed[0]?.error) {
      notifyError("恢复素材失败", failed[0].error);
    }
    itemFailures.value = failed;
    selectedIds.value = failed
      .map((item) => item.asset_id)
      .filter((id) => items.value.some((item) => item.asset_id === id));
    const conflicts = failed.filter(
      (item) => item.error && errorReason(item.error) === "placement_conflict",
    );
    if (conflicts.length > 0) {
      openConflict(conflicts.map((item) => item.asset_id));
    }
  } catch (caught) {
    actionError.value = normalizeError(caught);
    notifyError("恢复素材失败", caught);
  } finally {
    actionBusy.value = false;
    restorePending.value = null;
  }
}

async function retryConflicts(): Promise<void> {
  if (conflictBusy.value || conflictItems.value.length === 0) return;
  const ids = [...conflictItems.value];
  const path = conflictPath.value.trim() || "/";
  conflictBusy.value = true;
  conflictError.value = null;
  try {
    const outcome = await api.assetsRestore(
      buildTrashRestoreParams(ids, path),
      newIdempotencyKey("assets.restore"),
    );
    const failed = outcome.items.filter((item) => !item.ok);
    const succeeded = outcome.items.filter((item) => item.ok);
    const retried = new Set(ids);
    const remainingOld = itemFailures.value.filter((item) => !retried.has(item.asset_id));
    const newFailedIds = new Set(failed.map((item) => item.asset_id));
    itemFailures.value = [
      ...remainingOld.filter((item) => !newFailedIds.has(item.asset_id)),
      ...failed,
    ];
    if (outcome.success_count > 0) {
      const placement = succeeded[0]?.placement;
      notify({
        kind: failed.length === 0 && remainingOld.length === 0 ? "success" : "warning",
        title:
          failed.length === 0
            ? `已恢复 ${outcome.success_count} 个素材`
            : `已恢复 ${outcome.success_count} 个，${failed.length} 个失败`,
        detail:
          failed.length === 0 && remainingOld.length === 0 && placement
            ? `位置：${formatPlacement(placement)}`
            : undefined,
      });
      await reload();
    } else if (failed[0]?.error) {
      conflictError.value = failed[0].error;
    }
    selectedIds.value = itemFailures.value
      .map((item) => item.asset_id)
      .filter((id) => items.value.some((item) => item.asset_id === id));
    const stillConflicts = failed.filter(
      (item) => item.error && errorReason(item.error) === "placement_conflict",
    );
    if (stillConflicts.length > 0) {
      conflictItems.value = stillConflicts.map((item) => item.asset_id);
      if (!conflictError.value) conflictError.value = stillConflicts[0]?.error ?? null;
    } else {
      conflictItems.value = [];
      conflictError.value = null;
      conflictOpen.value = false;
    }
  } catch (caught) {
    conflictError.value = normalizeError(caught);
    notifyError("恢复素材失败", caught);
  } finally {
    conflictBusy.value = false;
  }
}

const active = ref(false);
let activatedOnce = false;

onMounted(() => {
  active.value = true;
  now.value = Date.now();
  countdownTimer = setInterval(() => {
    now.value = Date.now();
  }, 60_000);
  void reload();
});

onBeforeUnmount(() => {
  if (countdownTimer !== null) {
    clearInterval(countdownTimer);
    countdownTimer = null;
  }
});

onActivated(() => {
  active.value = true;
  // The initial activation follows onMounted on first mount.
  if (!activatedOnce) {
    activatedOnce = true;
    return;
  }
  void reload();
});

onDeactivated(() => {
  active.value = false;
});

watch(
  () => events.assets,
  () => {
    if (active.value) void reload();
  },
);
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3 p-3 sm:p-4">
        <div class="flex flex-wrap items-start justify-between gap-2">
          <div class="min-w-0">
            <h2 class="text-base font-semibold">回收站</h2>
            <p class="text-xs text-base-content/60">
              回收站素材到期后会被自动清除，期内可恢复；保留期与提前清除在「设置」中管理。
            </p>
          </div>
          <div class="flex shrink-0 items-center gap-2 text-xs">
            <span class="text-base-content/60">共 {{ total }} 个</span>
            <button
              type="button"
              class="btn btn-ghost btn-xs"
              :disabled="loader.loading.value"
              @click="reload()"
            >
              刷新
            </button>
          </div>
        </div>

        <div v-if="loader.error.value" class="flex flex-col gap-2">
          <ErrorNotice :error="loader.error.value" title="读取回收站失败" />
          <div>
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="loader.loading.value"
              @click="reload()"
            >
              重试
            </button>
          </div>
        </div>

        <ErrorNotice v-if="actionError" :error="actionError" title="恢复素材失败" />

        <div
          v-if="selectedIds.length > 0"
          class="flex flex-wrap items-center gap-2 rounded-box border border-primary/40 bg-primary/5 px-3 py-2 text-sm"
        >
          <span class="font-medium">已选择 {{ selectedIds.length }} 项</span>
          <button type="button" class="btn btn-ghost btn-xs" @click="clearSelection">取消选择</button>
          <button
            type="button"
            class="btn btn-primary btn-sm ml-auto"
            :disabled="actionBusy"
            @click="restoreAssets([...selectedIds], '__batch__')"
          >
            <span v-if="restorePending === '__batch__'" class="loading loading-spinner loading-xs"></span>
            恢复所选（{{ selectedIds.length }}）
          </button>
        </div>

        <div
          v-if="itemFailures.length > 0"
          class="flex flex-col gap-2 rounded-box border border-warning/60 bg-warning/10 p-2.5 text-xs"
        >
          <div class="font-medium">以下 {{ itemFailures.length }} 个素材未能恢复：</div>
          <div v-for="item in itemFailures" :key="item.asset_id" class="flex flex-col gap-1">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-mono text-[11px] text-base-content/70" :title="item.asset_id">
                {{ shortId(item.asset_id) }}
              </span>
              <button
                v-if="item.error && errorReason(item.error) === 'placement_conflict'"
                type="button"
                class="btn btn-outline btn-xs"
                @click="openConflict([item.asset_id])"
              >
                指定新位置重试
              </button>
            </div>
            <ErrorNotice v-if="item.error" :error="item.error" compact />
          </div>
          <button
            v-if="conflictAssetIds.length > 0"
            type="button"
            class="btn btn-warning btn-xs self-start"
            @click="openConflict(conflictAssetIds)"
          >
            为冲突素材指定新位置…
          </button>
        </div>

        <div
          v-if="loader.loading.value && items.length === 0"
          class="flex items-center justify-center gap-2 py-10 text-sm text-base-content/60"
        >
          <span class="loading loading-spinner loading-sm"></span>
          正在读取回收站…
        </div>
        <EmptyState
          v-else-if="items.length === 0 && !loader.error.value"
          title="回收站是空的"
          description="移入回收站的素材会显示在这里；到期前可以恢复，到期后会被自动清除。"
        />
        <template v-else-if="items.length > 0">
          <div class="overflow-x-auto rounded-box border border-base-300">
            <table class="table table-sm">
              <thead>
                <tr>
                  <th class="w-8">
                    <input
                      type="checkbox"
                      class="checkbox checkbox-xs"
                      :checked="allSelected"
                      aria-label="全选"
                      @change="toggleAll"
                    />
                  </th>
                  <th>素材</th>
                  <th class="hidden sm:table-cell">类型</th>
                  <th class="hidden lg:table-cell">原位置</th>
                  <th class="hidden lg:table-cell">移入时间</th>
                  <th>清除倒计时</th>
                  <th class="w-20"></th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="item in items"
                  :key="item.asset_id"
                  :class="{ 'bg-primary/5': selectedSet.has(item.asset_id) }"
                >
                  <td>
                    <input
                      type="checkbox"
                      class="checkbox checkbox-xs"
                      :checked="selectedSet.has(item.asset_id)"
                      :aria-label="`选择 ${item.title || shortId(item.asset_id)}`"
                      @change="toggleSelected(item.asset_id)"
                    />
                  </td>
                  <td class="min-w-32">
                    <div class="text-xs font-medium break-words">
                      {{ item.title || shortId(item.asset_id) }}
                    </div>
                    <div
                      v-if="item.title"
                      class="font-mono text-[10px] text-base-content/50"
                      :title="item.asset_id"
                    >
                      {{ shortId(item.asset_id) }}
                    </div>
                    <div class="text-[10px] text-base-content/60 lg:hidden">
                      {{ formatPlacement(item.placement) }} · {{ formatTime(item.trashed_at) }}
                    </div>
                  </td>
                  <td class="hidden sm:table-cell">
                    <Badge :text="label(ASSET_CLASS_LABELS, item.asset_class)" tone="ghost" />
                  </td>
                  <td class="hidden font-mono text-xs break-all lg:table-cell">{{ formatPlacement(item.placement) }}</td>
                  <td class="hidden whitespace-nowrap text-xs lg:table-cell">{{ formatTime(item.trashed_at) }}</td>
                  <td
                    class="whitespace-nowrap text-xs"
                    :title="`预计 ${formatTime(item.purge_after)} 清除`"
                  >
                    {{ formatTrashCountdown(item.purge_after, now) }}
                  </td>
                  <td class="text-right">
                    <button
                      type="button"
                      class="btn btn-outline btn-xs whitespace-nowrap"
                      :disabled="actionBusy"
                      @click="restoreAssets([item.asset_id], item.asset_id)"
                    >
                      <span
                        v-if="restorePending === item.asset_id"
                        class="loading loading-spinner loading-xs"
                      ></span>
                      {{ restorePending === item.asset_id ? "恢复中…" : "恢复" }}
                    </button>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>

          <div v-if="loadMoreError" class="flex flex-col gap-2">
            <ErrorNotice :error="loadMoreError" title="加载更多失败" compact />
          </div>
          <div v-if="hasMore" class="flex justify-center">
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="loadingMore"
              @click="loadMore()"
            >
              <span v-if="loadingMore" class="loading loading-spinner loading-xs"></span>
              {{ loadingMore ? "加载中…" : "加载更多" }}
            </button>
          </div>
        </template>
      </div>
    </section>

    <dialog class="modal" :class="{ 'modal-open': conflictOpen }">
      <div class="modal-box max-w-lg">
        <h3 class="text-lg font-semibold">恢复位置冲突</h3>
        <p class="mt-1 text-sm text-base-content/70">
          {{ conflictItems.length }} 个素材的原位置已被其他活跃素材占用，无法直接恢复。请提供一个新位置后重试{{
            conflictItems.length > 1 ? "；多个素材共用根目录 / 时可共享，非根路径在活跃素材间唯一" : ""
          }}。
        </p>
        <form class="mt-4 flex flex-col gap-3" @submit.prevent="retryConflicts">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">新的位置路径</span>
            <input
              v-model="conflictPath"
              class="input input-sm w-full font-mono"
              placeholder="/"
              :disabled="conflictBusy"
            />
            <span class="mt-1 text-[11px] text-base-content/50">根目录填 /；其他示例：/restored/burst。</span>
          </label>
          <ErrorNotice v-if="conflictError" :error="conflictError" title="恢复失败" />
          <div class="text-xs text-base-content/60">
            涉及素材：<span class="font-mono break-all">{{ conflictItems.map(shortId).join("、") }}</span>
          </div>
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="conflictBusy" @click="closeConflict">
              稍后处理
            </button>
            <button
              type="submit"
              class="btn btn-primary btn-sm"
              :disabled="conflictBusy || conflictItems.length === 0"
            >
              <span v-if="conflictBusy" class="loading loading-spinner loading-xs"></span>
              按新位置恢复
            </button>
          </div>
        </form>
      </div>
      <div class="modal-backdrop" @click="!conflictBusy && closeConflict()"></div>
    </dialog>
  </div>
</template>
