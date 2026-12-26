<script setup lang="ts">
import { computed, ref } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { makeError, normalizeError } from "../../core/transport.ts";
import type { ApiError, AssetView, CollectionOperationResult } from "../../core/types/index.ts";
import { collections } from "../../stores/collections.ts";
import { notify } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView }>();
const emit = defineEmits<{ changed: [] }>();

const chosen = ref("");
const busy = ref(false);
const error = ref<ApiError | null>(null);
const lastResult = ref<CollectionOperationResult | null>(null);

// Membership is metadata: it changes only through `collections.update`.
const memberIds = computed(() => props.asset.metadata.fields.collections ?? []);
const members = computed(() =>
  memberIds.value.map((id) => ({ id, view: collections.items.find((item) => item.collection_id === id) })),
);
const candidates = computed(() => collections.items.filter((item) => !memberIds.value.includes(item.collection_id)));

function report(result: CollectionOperationResult | undefined, verb: string): void {
  if (!result) {
    error.value = makeError("internal", "Core 返回了空的操作结果。", { reason: "empty_items" });
    return;
  }
  lastResult.value = result;
  if (result.ok) {
    const changed = [...(result.added ?? []), ...(result.removed ?? [])].length;
    notify({ kind: "success", title: changed > 0 ? `已${verb}` : `无需变更（${verb}）` });
  } else if (result.error) {
    error.value = result.error;
  }
}

async function update(operations: Record<string, unknown>[], verb: string): Promise<void> {
  busy.value = true;
  error.value = null;
  try {
    const result = await api.collectionsUpdate({ operations });
    report(result.operations[0], verb);
    emit("changed");
  } catch (caught) {
    error.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

function add(): void {
  if (!chosen.value) return;
  void update([{ op: "add_members", collection_id: chosen.value, asset_ids: [props.asset.asset_id] }], "加入集合");
  chosen.value = "";
}

function remove(collectionId: string): void {
  void update([{ op: "remove_members", collection_id: collectionId, asset_ids: [props.asset.asset_id] }], "移出集合");
}
</script>

<template>
  <div class="flex flex-col gap-2 text-sm">
    <div class="text-xs text-base-content/60">集合成员只能通过 <code class="rounded bg-base-200 px-1">collections.update</code> 修改；每次成员变化都会写入新的元数据修订。</div>
    <div class="flex flex-wrap items-center gap-1">
      <template v-if="members.length > 0">
        <div v-for="member in members" :key="member.id" class="badge badge-outline badge-sm gap-1">
          {{ member.view?.name ?? member.id }}
          <button
            type="button"
            class="ml-1 text-base-content/60 hover:text-error"
            :title="`从 ${member.view?.name ?? member.id} 移除`"
            :disabled="busy"
            @click="remove(member.id)"
          >
            ✕
          </button>
        </div>
      </template>
      <span v-else class="text-base-content/50">不属于任何集合</span>
    </div>
    <div class="flex items-center gap-2">
      <select v-model="chosen" class="select select-sm max-w-56">
        <option value="">选择集合…</option>
        <option v-for="item in candidates" :key="item.collection_id" :value="item.collection_id">{{ item.name }}</option>
      </select>
      <button type="button" class="btn btn-sm" :disabled="busy || !chosen || asset.lifecycle.status !== 'active'" @click="add">加入集合</button>
      <Badge v-if="lastResult?.revision !== undefined" :text="`集合修订 ${lastResult.revision}`" tone="ghost" />
    </div>
    <ErrorNotice v-if="collections.error" :error="collections.error" title="无法读取集合列表" compact />
    <ErrorNotice v-if="error" :error="error" title="集合成员更新失败" compact />
  </div>
</template>
