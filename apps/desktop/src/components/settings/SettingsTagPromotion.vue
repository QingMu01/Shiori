<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatTime, shortId } from "../../core/format.ts";
import { UPDATE_STATUS_LABELS, label } from "../../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, TagPromotion, TagPromotionPolicy } from "../../core/types/index.ts";
import { openAsset } from "../../stores/navigation.ts";
import { notify, notifyError } from "../../stores/notice.ts";

interface RevertItem {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  status: string;
  removed_tags: string[];
  metadata_revision?: number;
}

interface RevertResult {
  batch_key: string;
  dry_run: boolean;
  items: RevertItem[];
  success_count: number;
  failure_count: number;
  status: string;
}

const policy = ref<TagPromotionPolicy | null>(null);
const form = reactive({ enabled: false, min_confidence: "0.8" });
const policyError = ref<ApiError | null>(null);
const promotions = ref<TagPromotion[]>([]);
const listLoaderError = ref<ApiError | null>(null);
const filter = reactive({ batch_key: "", asset_id: "" });
const revertTarget = ref<string | null>(null);
const revertPreview = ref<RevertResult | null>(null);
const revertError = ref<ApiError | null>(null);
const revertOutcome = ref<RevertResult | null>(null);
const busy = ref(false);

const policyDirty = computed(
  () => policy.value !== null && (form.enabled !== policy.value.enabled || form.min_confidence.trim() !== String(policy.value.min_confidence)),
);

/** Records grouped by batch; a batch is pending while some record is not reverted. */
const batches = computed(() => {
  const groups = new Map<string, { key: string; records: TagPromotion[]; pending: number; created_at: string }>();
  for (const record of promotions.value) {
    const group = groups.get(record.batch_key) ?? { key: record.batch_key, records: [], pending: 0, created_at: record.created_at };
    group.records.push(record);
    if (!record.reverted_at) group.pending += 1;
    groups.set(record.batch_key, group);
  }
  return [...groups.values()];
});

async function loadPolicy(): Promise<void> {
  try {
    const result = await api.adminTagPromotionGet();
    policy.value = result;
    form.enabled = result.enabled;
    form.min_confidence = String(result.min_confidence);
  } catch (caught) {
    policyError.value = normalizeError(caught);
  }
}

async function loadPromotions(): Promise<void> {
  listLoaderError.value = null;
  try {
    const params: Record<string, unknown> = {};
    if (filter.batch_key.trim()) params.batch_key = filter.batch_key.trim();
    if (filter.asset_id.trim()) params.asset_id = filter.asset_id.trim();
    const result = await api.adminTagPromotionList(params);
    promotions.value = result.promotions;
  } catch (caught) {
    listLoaderError.value = normalizeError(caught);
  }
}

async function savePolicy(): Promise<void> {
  policyError.value = null;
  busy.value = true;
  const params: Record<string, unknown> = {};
  if (policy.value && form.enabled !== policy.value.enabled) params.enabled = form.enabled;
  if (policy.value && form.min_confidence.trim() !== String(policy.value.min_confidence)) {
    params.min_confidence = Number(form.min_confidence.trim());
  }
  try {
    const result = await api.adminTagPromotionSet(params, newIdempotencyKey("admin.tag_promotion.set"));
    policy.value = result;
    form.enabled = result.enabled;
    form.min_confidence = String(result.min_confidence);
    notify({ kind: "success", title: "标签晋升策略已保存" });
  } catch (caught) {
    policyError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

/** Reverts always start with a dry run so the operator sees what would be removed. */
async function revert(batchKey: string, dryRun: boolean, key?: string): Promise<RevertResult> {
  const params: Record<string, unknown> = { batch_key: batchKey };
  if (dryRun) params.dry_run = true;
  const result = await api.adminTagPromotionRevert(params, key ?? newIdempotencyKey("admin.tag_promotion.revert"));
  return result as unknown as RevertResult;
}

async function openRevert(batchKey: string): Promise<void> {
  revertTarget.value = batchKey;
  revertPreview.value = null;
  revertOutcome.value = null;
  revertError.value = null;
  busy.value = true;
  try {
    revertPreview.value = await revert(batchKey, true);
  } catch (caught) {
    revertError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

async function confirmRevert(): Promise<void> {
  const batchKey = revertTarget.value;
  if (!batchKey) return;
  busy.value = true;
  try {
    revertOutcome.value = await revert(batchKey, false);
    notify({ kind: "success", title: `批次回滚完成：${label(UPDATE_STATUS_LABELS, revertOutcome.value.status)}` });
    await loadPromotions();
  } catch (caught) {
    revertError.value = normalizeError(caught);
    notifyError("回滚晋升批次失败", caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void loadPolicy();
  void loadPromotions();
});
</script>

<template>
  <div class="flex flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">标签自动晋升策略</h2>
        <div class="text-xs text-base-content/60">
          开启后，语义建议中归一化属于受控词表、置信度不低于阈值且资产尚未拥有的标签会自动写入权威标签，来源记为
          <code class="rounded bg-base-200 px-1">system</code>、策略 <code class="rounded bg-base-200 px-1">tag_promotion</code>，并标记为未复核。
        </div>
        <ErrorNotice v-if="policyError" :error="policyError" title="读取/保存晋升策略失败" compact />
        <form class="flex flex-wrap items-center gap-4 text-sm" @submit.prevent="savePolicy">
          <label class="flex items-center gap-2">
            <input v-model="form.enabled" type="checkbox" class="checkbox checkbox-xs" />
            启用自动晋升
          </label>
          <label class="flex flex-wrap items-center gap-2 whitespace-nowrap">
            最低置信度（0–1）
            <input v-model="form.min_confidence" class="input input-sm w-24" inputmode="decimal" />
          </label>
          <button type="submit" class="btn btn-primary btn-sm" :disabled="busy || !policyDirty">保存策略</button>
        </form>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">晋升记录</h2>
        <div class="flex flex-wrap items-center gap-2">
          <input v-model="filter.batch_key" class="input input-sm font-mono" placeholder="按批次筛选" />
          <input v-model="filter.asset_id" class="input input-sm font-mono" placeholder="按资产筛选" />
          <button type="button" class="btn btn-sm" :disabled="busy" @click="loadPromotions">查询</button>
          <span class="text-xs text-base-content/60">{{ promotions.length }} 条（最多 500 条）</span>
        </div>
        <ErrorNotice v-if="listLoaderError" :error="listLoaderError" title="读取晋升记录失败" compact />
        <div class="flex flex-col gap-2">
          <div v-for="batch in batches" :key="batch.key" class="rounded border border-base-300 p-2 text-sm">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-mono text-xs">{{ batch.key }}</span>
              <Badge :text="`${batch.records.length} 条记录`" tone="ghost" />
              <Badge :text="batch.pending > 0 ? `${batch.pending} 条未回滚` : '已全部回滚'" :tone="batch.pending > 0 ? 'info' : 'success'" />
              <span class="text-xs text-base-content/60">{{ formatTime(batch.created_at) }}</span>
              <button
                type="button"
                class="btn btn-outline btn-error btn-xs"
                :disabled="busy || batch.pending === 0"
                @click="openRevert(batch.key)"
              >
                按批次回滚
              </button>
            </div>
            <ul class="mt-1 flex flex-col gap-0.5 text-xs">
              <li v-for="record in batch.records" :key="record.promotion_id" class="break-words">
                <button type="button" class="link link-hover font-mono" @click="openAsset(record.asset_id)">{{ shortId(record.asset_id) }}</button>
                修订 {{ record.from_revision }} → {{ record.to_revision }}：
                <span v-for="tag in record.tags" :key="tag" class="badge badge-ghost badge-xs">{{ tag }}</span>
                <span class="text-base-content/60">{{ record.provider_id }} / {{ record.model }}</span>
                <span v-if="record.reverted_at" class="text-base-content/60">（已回滚 {{ formatTime(record.reverted_at) }}）</span>
              </li>
            </ul>
          </div>
          <div v-if="batches.length === 0 && !listLoaderError" class="text-sm text-base-content/60">没有晋升记录。</div>
        </div>
      </div>
    </section>

    <!-- Two-step revert: the dialog opens with a dry run and only then offers the irreversible commit. -->
    <dialog class="modal" :class="{ 'modal-open': revertTarget !== null }">
      <div class="modal-box max-w-2xl">
        <h3 class="text-lg font-semibold">回滚晋升批次 {{ revertTarget }}</h3>
        <div v-if="revertOutcome" class="py-2 text-sm">
          <div>
            回滚结果：{{ label(UPDATE_STATUS_LABELS, revertOutcome.status) }}（成功 {{ revertOutcome.success_count }}，失败 {{ revertOutcome.failure_count }}）
          </div>
          <ul class="mt-1 flex flex-col gap-0.5 text-xs">
            <li v-for="item in revertOutcome.items" :key="item.asset_id" class="break-words">
              <span class="font-mono">{{ shortId(item.asset_id) }}</span>
              <Badge :text="label(UPDATE_STATUS_LABELS, item.status)" :tone="item.ok ? 'success' : 'error'" />
              <span v-if="item.metadata_revision !== undefined" class="text-base-content/60">修订 {{ item.metadata_revision }}</span>
              <span v-if="item.error" class="text-error">{{ item.error.code }}{{ item.error.details.reason ? ` / ${item.error.details.reason}` : "" }}</span>
            </li>
          </ul>
        </div>
        <div v-else class="py-2 text-sm">
          <div v-if="busy && !revertPreview" class="loading loading-spinner loading-sm"></div>
          <template v-if="revertPreview">
            <div>
              预演结果：{{ label(UPDATE_STATUS_LABELS, revertPreview.status) }}（成功 {{ revertPreview.success_count }}，失败 {{ revertPreview.failure_count }}）。
              确认后将为每个受影响资产写入新修订并移除下列标签；资产已清除或来源已变化时记为不变或失败。
            </div>
            <div class="max-h-72 overflow-auto">
              <table class="table table-xs">
                <thead>
                  <tr><th>资产</th><th>状态</th><th>将移除的标签</th></tr>
                </thead>
                <tbody>
                  <tr v-for="item in revertPreview.items" :key="item.asset_id">
                    <td class="font-mono text-xs">{{ shortId(item.asset_id) }}</td>
                    <td>
                      <Badge :text="label(UPDATE_STATUS_LABELS, item.status)" :tone="item.ok ? (item.status === 'would_revert' ? 'warning' : 'ghost') : 'error'" />
                      <span v-if="item.error" class="text-xs text-error">{{ item.error.code }}{{ item.error.details.reason ? ` / ${item.error.details.reason}` : "" }}</span>
                    </td>
                    <td><span v-for="tag in item.removed_tags" :key="tag" class="badge badge-ghost badge-xs">{{ tag }}</span></td>
                  </tr>
                </tbody>
              </table>
            </div>
          </template>
          <ErrorNotice v-if="revertError" :error="revertError" compact />
        </div>
        <div class="modal-action">
          <button type="button" class="btn btn-ghost btn-sm" :disabled="busy" @click="revertTarget = null">
            {{ revertOutcome ? "完成" : "返回" }}
          </button>
          <button
            v-if="!revertOutcome"
            type="button"
            class="btn btn-error btn-sm"
            :disabled="busy || !revertPreview || revertPreview.items.every((item) => item.status !== 'would_revert')"
            @click="confirmRevert"
          >
            确认回滚
          </button>
        </div>
      </div>
      <div class="modal-backdrop" @click="!busy && (revertTarget = null)"></div>
    </dialog>
  </div>
</template>
