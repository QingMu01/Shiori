<script setup lang="ts">
import { ref } from "vue";

import Badge from "./Badge.vue";
import ErrorNotice from "./ErrorNotice.vue";
import { api } from "../core/api.ts";
import { LIFECYCLE_LABELS, UPDATE_STATUS_LABELS, label } from "../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type { ApiError, LifecycleBatchResult } from "../core/types/index.ts";
import { openAsset } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";

const emit = defineEmits<{ changed: [assetId: string] }>();

const assetIdInput = ref("");
const placementInput = ref("");
const busy = ref(false);
const error = ref<ApiError | null>(null);
const result = ref<LifecycleBatchResult | null>(null);

function resetFeedback(): void {
  error.value = null;
  result.value = null;
}

async function restoreAsset(): Promise<void> {
  const assetId = assetIdInput.value.trim();
  if (!assetId) {
    notify({ kind: "warning", title: "请填写要恢复的资产 ID" });
    return;
  }
  busy.value = true;
  resetFeedback();
  const placement = placementInput.value.trim();
  try {
    const outcome = await api.assetsRestore(
      {
        items: [
          {
            asset_id: assetId,
            ...(placement ? { placement: { path: placement } } : {}),
          },
        ],
      },
      newIdempotencyKey("assets.restore"),
    );
    const first = outcome.items[0];
    if (!first) {
      error.value = makeError("internal", "Core 没有返回恢复结果。");
      return;
    }
    if (first.ok) {
      result.value = outcome;
      const placementText = first.placement?.path ? `，位置 ${first.placement.path}` : "";
      notify({ kind: "success", title: `资产已恢复${placementText}` });
      assetIdInput.value = first.asset_id;
      placementInput.value = first.placement?.path ?? placement;
      emit("changed", first.asset_id);
      return;
    }
    if (first.error) {
      error.value = first.error;
      notifyError("恢复资产失败", first.error);
    } else {
      error.value = makeError("internal", "恢复资产失败，Core 未返回错误详情。");
    }
  } catch (caught) {
    error.value = normalizeError(caught);
    notifyError("恢复资产失败", caught);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="rounded border border-base-300 p-2 text-xs">
    <details>
      <summary class="cursor-pointer text-sm font-medium">回收站恢复（按资产 ID）</summary>
      <form class="mt-2 flex flex-col gap-2" @submit.prevent="restoreAsset">
        <label class="form-control">
          <span class="mb-1 text-base-content/60">资产 ID</span>
          <input
            v-model="assetIdInput"
            class="input input-xs w-full font-mono"
            placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
          />
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">恢复位置（可选；留空沿用原位置，冲突时可指定新路径）</span>
          <input
            v-model="placementInput"
            class="input input-xs w-full font-mono"
            placeholder="/effects/burst"
          />
        </label>
        <button type="submit" class="btn btn-outline btn-sm self-start" :disabled="busy">
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          恢复资产
        </button>
      </form>
      <ErrorNotice v-if="error" class="mt-2" :error="error" title="恢复资产失败" />
      <template v-if="result">
        <div v-for="item in result.items" :key="item.asset_id" class="mt-2 flex flex-col gap-1 rounded bg-base-200 p-2">
          <div class="flex flex-wrap items-center gap-1">
            <span class="font-mono">{{ item.asset_id }}</span>
            <Badge
              :text="label(UPDATE_STATUS_LABELS, item.status) || item.status"
              :tone="item.ok ? 'success' : 'error'"
            />
            <Badge v-if="item.lifecycle" :text="label(LIFECYCLE_LABELS, item.lifecycle.status)" tone="ghost" />
          </div>
          <div v-if="item.placement" class="text-base-content/70">位置：<span class="font-mono">{{ item.placement.path }}</span></div>
          <ErrorNotice v-if="item.error" :error="item.error" compact />
          <button
            v-if="item.ok"
            type="button"
            class="link link-hover self-start font-mono"
            @click="openAsset(item.asset_id)"
          >
            在整理页打开
          </button>
        </div>
      </template>
    </details>
  </section>
</template>
