<script setup lang="ts">
import { computed, onMounted, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ConfirmDialog from "../../components/ConfirmDialog.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatTime, parseCount } from "../../core/format.ts";
import {
  BATCH_STATUS_LABELS,
  LIFECYCLE_LABELS,
  UPDATE_STATUS_LABELS,
  label,
} from "../../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, PurgeBatchResult, RetentionPolicy } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const policy = ref<RetentionPolicy | null>(null);
const loadError = ref<ApiError | null>(null);
const secondsText = ref("");
const saveError = ref<ApiError | null>(null);
const busy = ref(false);

const purgeInput = ref("");
const dryRun = ref(true);
const purgeError = ref<ApiError | null>(null);
const purgeResult = ref<PurgeBatchResult | null>(null);
const confirmPurge = ref(false);

const purgeIds = computed(() =>
  purgeInput.value
    .split(/[\r\n,，]+/)
    .map((id) => id.trim())
    .filter((id) => id.length > 0),
);

const daysText = computed(() => {
  const current = policy.value;
  if (!current) return "";
  if (current.trash_retention_seconds === 0) return "0 秒（到期立即清除）";
  const days = current.trash_retention_seconds / 86400;
  return `${Number.isInteger(days) ? days : days.toFixed(2)} 天`;
});

const secondsDirty = computed(
  () =>
    policy.value !== null &&
    secondsText.value.trim() !== String(policy.value.trash_retention_seconds),
);

async function load(): Promise<void> {
  loadError.value = null;
  try {
    const result = await api.adminRetentionGet();
    policy.value = result;
    secondsText.value = String(result.trash_retention_seconds);
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
}

async function save(): Promise<void> {
  saveError.value = null;
  const seconds = parseCount(secondsText.value);
  if (seconds === undefined) {
    saveError.value = makeError("invalid_request", "保留秒数必须是非负整数。", {
      field: "trash_retention_seconds",
      reason: "invalid_type",
    });
    return;
  }
  busy.value = true;
  try {
    const result = await api.adminRetentionSet(
      { trash_retention_seconds: seconds },
      newIdempotencyKey("admin.retention.set"),
    );
    policy.value = result;
    secondsText.value = String(result.trash_retention_seconds);
    notify({ kind: "success", title: "回收站保留策略已保存" });  } catch (caught) {
    saveError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

function requestPurge(): void {
  purgeError.value = null;
  if (purgeIds.value.length === 0) {
    notify({ kind: "warning", title: "请填写至少一个素材 ID" });
    return;
  }
  if (!dryRun.value) {
    confirmPurge.value = true;
    return;
  }
  void runPurge();
}

async function runPurge(): Promise<void> {
  confirmPurge.value = false;
  const ids = purgeIds.value;
  if (ids.length === 0) return;
  busy.value = true;
  purgeError.value = null;
  purgeResult.value = null;
  try {
    const result = await api.adminRetentionPurge(
      {
        dry_run: dryRun.value,
        items: ids.map((assetId) => ({ asset_id: assetId })),
      },
      newIdempotencyKey("admin.retention.purge"),
    );
    purgeResult.value = result;
    notify({
      kind: result.failure_count > 0 ? "warning" : "success",
      title: `提前清除${dryRun.value ? "预演" : ""}：成功 ${result.success_count}，失败 ${result.failure_count}`,
    });
  } catch (caught) {
    purgeError.value = normalizeError(caught);
    notifyError("提前清除失败", caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void load();
});
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">回收站保留期限</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          素材移入回收站后，超过保留期限会自动清理并释放原始文件；到期前可以随时在“素材库 > 回收站”恢复。修改期限会按新期限重算所有回收站素材的清除时间。
        </div>
        <details class="text-xs text-base-content/60">
          <summary class="cursor-pointer select-none">技术细节</summary>
          <p class="mt-1">
            <code class="rounded bg-base-200 px-1">trash_retention_seconds</code> 控制移入回收站后到物理清除的期限；修改后会按新期限重算所有回收站资产的
            <code class="rounded bg-base-200 px-1">purge_after</code>。
          </p>
        </details>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取保留策略失败" />
        <template v-else-if="policy">
          <div class="grid gap-x-6 gap-y-1 text-xs sm:grid-cols-2">
            <div class="contents">
              <span class="text-base-content/60">当前保留秒数</span>
              <span class="font-mono tabular-nums">{{ policy.trash_retention_seconds }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">约合</span>
              <span>{{ daysText }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">最近设置</span>
              <span>{{ policy.updated_at ? formatTime(policy.updated_at) : "默认值（未修改）" }}</span>
            </div>
          </div>
          <form class="flex flex-wrap items-end gap-2 text-sm" @submit.prevent="save">
            <label class="form-control min-w-0 flex-1 sm:flex-none">
              <span class="mb-1 text-xs text-base-content/60">新的保留秒数（0–31536000，默认 604800 = 7 天）</span>
              <input v-model="secondsText" class="input input-sm w-full sm:w-48" inputmode="numeric" />
            </label>
            <button type="submit" class="btn btn-primary btn-sm" :disabled="busy || !secondsDirty">
              保存策略
            </button>
            <span v-if="!secondsDirty" class="pb-1 text-xs text-base-content/60">没有未保存的修改</span>
          </form>
          <ErrorNotice v-if="saveError" :error="saveError" title="保存保留策略失败" compact />
        </template>
        <div v-else class="loading loading-spinner loading-sm"></div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">提前清除（高级）</h2>
        <div class="text-xs text-base-content/60">
          管理员可按素材 ID 立即永久删除活跃或回收站中的素材；正式清除不可恢复，并会清理不再使用的原始文件。建议先用“预演”查看逐项结果。
        </div>
        <label class="form-control text-sm">
          <span class="mb-1 text-xs text-base-content/60">素材 ID（逗号或换行分隔，最多 100 项）</span>
          <textarea
            v-model="purgeInput"
            rows="3"
            class="textarea textarea-sm w-full font-mono"
            placeholder="018f4c2a-0000-7000-8000-000000000001"
          ></textarea>
        </label>
        <div class="flex flex-wrap items-center gap-3 text-sm">
          <label class="flex items-center gap-1">
            <input v-model="dryRun" type="checkbox" class="checkbox checkbox-xs" />
            仅预演（不写入）
          </label>
          <button
            type="button"
            class="btn btn-sm"
            :class="dryRun ? 'btn-outline' : 'btn-error'"
            :disabled="busy"
            @click="requestPurge"
          >
            <span v-if="busy" class="loading loading-spinner loading-xs"></span>
            {{ dryRun ? "预演清除" : "提前清除" }}
          </button>
          <span class="text-xs text-base-content/60">解析到 {{ purgeIds.length }} 个 ID</span>
        </div>
        <ErrorNotice v-if="purgeError" :error="purgeError" title="提前清除失败" />
        <template v-if="purgeResult">
          <div class="flex flex-wrap items-center gap-2 text-xs">
            <Badge :text="purgeResult.dry_run ? '预演（未写入）' : '正式清除'" tone="ghost" />
            <Badge
              :text="label(BATCH_STATUS_LABELS, purgeResult.status) || purgeResult.status"
              :tone="purgeResult.status === 'succeeded' ? 'success' : purgeResult.status === 'partial' ? 'warning' : 'error'"
            />
            <span>成功 {{ purgeResult.success_count }} / 失败 {{ purgeResult.failure_count }}</span>
          </div>
          <div class="overflow-x-auto">
            <table class="table table-xs">
              <thead>
                <tr>
                  <th>素材 ID</th>
                  <th>处理结果</th>
                  <th>当前状态</th>
                  <th>错误</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="item in purgeResult.items" :key="item.asset_id">
                  <td class="font-mono text-xs">{{ item.asset_id }}</td>
                  <td>
                    <Badge
                      :text="label(UPDATE_STATUS_LABELS, item.status) || item.status"
                      :tone="item.ok ? 'success' : 'error'"
                    />
                  </td>
                  <td>{{ item.lifecycle ? label(LIFECYCLE_LABELS, item.lifecycle.status) : "—" }}</td>
                  <td><ErrorNotice v-if="item.error" :error="item.error" compact /></td>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
      </div>
    </section>

    <ConfirmDialog
      :open="confirmPurge"
      title="提前清除素材"
      :message="`将对 ${purgeIds.length} 个素材执行不可恢复的提前清除，并可能删除无引用的原始文件。确定继续吗？`"
      confirm-label="提前清除"
      danger
      :busy="busy"
      @confirm="runPurge"
      @cancel="confirmPurge = false"
    />
  </div>
</template>
