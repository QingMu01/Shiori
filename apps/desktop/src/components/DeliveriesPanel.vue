<script setup lang="ts">
import { onMounted, ref, watch } from "vue";

import Badge from "./Badge.vue";
import ErrorNotice from "./ErrorNotice.vue";
import { api } from "../core/api.ts";
import { formatBytes, formatTime, shortId } from "../core/format.ts";
import { DELIVERY_STATUS_LABELS, label } from "../core/labels.ts";
import { normalizeError } from "../core/transport.ts";
import type {
  ApiError,
  DeliveriesListParams,
  DeliveryStatus,
  DeliverySummary,
  DeliveryView,
} from "../core/types.ts";
import { events } from "../stores/events.ts";
import { openJob } from "../stores/navigation.ts";
import { loadOutputRoots, outputRoots } from "../stores/outputRoots.ts";

const STATUS_TONE: Record<string, "ghost" | "info" | "success" | "error" | "neutral"> = {
  queued: "ghost",
  running: "info",
  delivered: "success",
  failed: "error",
};

function statusTone(status: string): "ghost" | "info" | "success" | "error" | "neutral" {
  return STATUS_TONE[status] ?? "neutral";
}
const STATUSES = ["queued", "running", "delivered", "failed"] as const;

const statusFilter = ref<"" | DeliveryStatus>("");
const rootFilter = ref("");
const deliveries = ref<DeliverySummary[]>([]);
const nextCursor = ref<string | undefined>(undefined);
const hasMore = ref(false);
const loading = ref(false);
const error = ref<ApiError | null>(null);
let sequence = 0;

const selectedId = ref<string | null>(null);
const detail = ref<DeliveryView | null>(null);
const detailLoading = ref(false);
const detailError = ref<ApiError | null>(null);
const includeManifest = ref(false);

function listParams(cursor?: string): DeliveriesListParams {
  const params: DeliveriesListParams = { limit: 50 };
  if (statusFilter.value) params.status = statusFilter.value;
  if (rootFilter.value) params.root_id = rootFilter.value;
  if (cursor) params.cursor = cursor;
  return params;
}

async function load(reset: boolean): Promise<void> {
  if (!reset && (loading.value || !hasMore.value)) return;
  const current = ++sequence;
  loading.value = true;
  if (reset) error.value = null;
  const cursor = reset ? undefined : nextCursor.value;
  try {
    const result = await api.deliveriesList(listParams(cursor));
    if (current !== sequence) return;
    deliveries.value = reset ? result.deliveries : [...deliveries.value, ...result.deliveries];
    nextCursor.value = result.next_cursor;
    hasMore.value = result.has_more;
  } catch (caught) {
    if (current === sequence) error.value = normalizeError(caught);
  } finally {
    if (current === sequence) loading.value = false;
  }
}

async function fetchDetail(deliveryId: string): Promise<void> {
  detailLoading.value = true;
  detailError.value = null;
  try {
    const outcome = await api.deliveriesGet({
      delivery_id: deliveryId,
      include_manifest: includeManifest.value,
    });
    if (selectedId.value === deliveryId) detail.value = outcome;
  } catch (caught) {
    if (selectedId.value === deliveryId) {
      detail.value = null;
      detailError.value = normalizeError(caught);
    }
  } finally {
    if (selectedId.value === deliveryId) detailLoading.value = false;
  }
}

function openDelivery(delivery: DeliverySummary): void {
  selectedId.value = delivery.delivery_id;
  detail.value = null;
  includeManifest.value = false;
  void fetchDetail(delivery.delivery_id);
}

function toggleManifest(event: Event): void {
  includeManifest.value = (event.target as HTMLInputElement).checked;
  if (selectedId.value) void fetchDetail(selectedId.value);
}

function rootText(rootId: string): string {
  const root = outputRoots.items.find((item) => item.root_id === rootId);
  if (!root) return shortId(rootId);
  return root.label ? `${root.label}（${shortId(root.root_id)}）` : root.path;
}

onMounted(() => {
  void loadOutputRoots(true);
  void load(true);
});

watch([statusFilter, rootFilter], () => {
  selectedId.value = null;
  detail.value = null;
  void load(true);
});

watch(
  () => events.deliveries,
  () => {
    void load(true);
    if (selectedId.value) void fetchDetail(selectedId.value);
  },
);
</script>

<template>
  <section class="card bg-base-100 shadow-sm">
    <div class="card-body gap-3">
      <h2 class="card-title text-base">交付记录</h2>
      <div class="flex flex-wrap items-center gap-2 text-sm">
        <label class="flex items-center gap-1 whitespace-nowrap">
          状态
          <select v-model="statusFilter" class="select select-sm">
            <option value="">全部</option>
            <option v-for="status in STATUSES" :key="status" :value="status">{{ label(DELIVERY_STATUS_LABELS, status) }}</option>
          </select>
        </label>
        <label class="flex items-center gap-1 whitespace-nowrap">
          输出根
          <select v-model="rootFilter" class="select select-sm">
            <option value="">全部</option>
            <option v-for="root in outputRoots.items" :key="root.root_id" :value="root.root_id">
              {{ root.label ? `${root.label} · ` : "" }}{{ root.path }}
            </option>
          </select>
        </label>
        <button type="button" class="btn btn-ghost btn-xs" :disabled="loading" @click="load(true)">刷新</button>
        <span class="text-xs text-base-content/60">响应只含 root_id 与相对路径，不返回绝对 target_path。</span>
      </div>
      <ErrorNotice v-if="error" :error="error" title="读取交付记录失败" />
      <div class="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <div class="flex flex-col gap-2">
          <div class="overflow-auto">
            <table class="table table-sm table-pin-header">
              <thead>
                <tr>
                  <th>交付</th>
                  <th>状态</th>
                  <th>目标相对路径</th>
                  <th>项目 / 输出</th>
                  <th>总字节</th>
                  <th>清单 SHA-256</th>
                  <th>创建 / 完成</th>
                </tr>
              </thead>
              <tbody>
                <tr v-if="deliveries.length === 0 && !loading">
                  <td colspan="7" class="text-center text-base-content/60">没有交付记录。</td>
                </tr>
                <tr
                  v-for="item in deliveries"
                  :key="item.delivery_id"
                  class="hover cursor-pointer"
                  :class="{ 'bg-base-200': item.delivery_id === selectedId }"
                  @click="openDelivery(item)"
                >
                  <td class="font-mono text-xs" :title="item.delivery_id">{{ shortId(item.delivery_id) }}</td>
                  <td>
                    <Badge
                      :text="label(DELIVERY_STATUS_LABELS, item.status)"
                      :tone="statusTone(item.status)"
                    />
                  </td>
                  <td class="max-w-56 break-all font-mono text-xs">{{ item.target_relative_path }}</td>
                  <td class="text-xs tabular-nums">{{ item.item_count }} / {{ item.output_count }}</td>
                  <td class="text-xs tabular-nums">{{ formatBytes(item.total_bytes) }}</td>
                  <td class="font-mono text-xs" :title="item.manifest_sha256">
                    {{ item.manifest_sha256 ? shortId(item.manifest_sha256) : "—" }}
                  </td>
                  <td class="text-xs">{{ formatTime(item.created_at) }}<br />{{ formatTime(item.delivered_at ?? item.failed_at) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div class="flex items-center justify-between text-xs text-base-content/60">
            <span>已加载 {{ deliveries.length }} 条</span>
            <button type="button" class="btn btn-ghost btn-xs" :disabled="!hasMore || loading" @click="load(false)">
              <span v-if="loading" class="loading loading-spinner loading-xs"></span>
              加载更多
            </button>
          </div>
        </div>

        <div class="flex flex-col gap-2 rounded border border-base-300 p-2">
          <div class="text-sm font-medium">交付详情</div>
          <div v-if="!selectedId" class="text-xs text-base-content/60">点击左侧交付查看状态、清单摘要与失败原因。</div>
          <template v-else>
            <div v-if="detailLoading && !detail" class="loading loading-spinner loading-sm"></div>
            <ErrorNotice v-if="detailError" :error="detailError" title="读取交付详情失败" />
            <template v-if="detail">
              <div class="flex flex-wrap items-center gap-2 text-xs">
                <Badge
                  :text="label(DELIVERY_STATUS_LABELS, detail.delivery.status)"
                  :tone="statusTone(detail.delivery.status)"
                />
                <button type="button" class="btn btn-primary btn-xs" @click="openJob(detail.delivery.job_id)">查看任务</button>
                <span class="font-mono break-all" :title="detail.delivery.delivery_id">{{ detail.delivery.delivery_id }}</span>
              </div>
              <div class="grid grid-cols-2 gap-x-4 gap-y-1 text-xs">
                <span class="text-base-content/60">任务</span>
                <span class="font-mono">{{ detail.delivery.job_id }}</span>
                <span class="text-base-content/60">输出根</span>
                <span class="break-all">{{ rootText(detail.delivery.root_id) }}</span>
                <span class="text-base-content/60">目标相对路径</span>
                <span class="break-all font-mono">{{ detail.delivery.target_relative_path }}</span>
                <span class="text-base-content/60">处理器</span>
                <span class="font-mono">{{ detail.delivery.processor.id }} v{{ detail.delivery.processor.version }}</span>
                <span class="text-base-content/60">清单 schema</span>
                <span class="font-mono">{{ detail.delivery.manifest_schema ?? "—" }}</span>
                <span class="text-base-content/60">清单 SHA-256</span>
                <span class="break-all font-mono">{{ detail.delivery.manifest_sha256 ?? "—" }}</span>
                <span class="text-base-content/60">清单字节</span>
                <span>{{ detail.delivery.manifest_size_bytes !== undefined ? formatBytes(detail.delivery.manifest_size_bytes) : "—" }}</span>
                <span class="text-base-content/60">项目 / 输出 / 字节</span>
                <span>{{ detail.delivery.item_count }} / {{ detail.delivery.output_count }} / {{ formatBytes(detail.delivery.total_bytes) }}</span>
                <span class="text-base-content/60">创建 / 开始</span>
                <span>{{ formatTime(detail.delivery.created_at) }} · {{ formatTime(detail.delivery.started_at) }}</span>
                <span class="text-base-content/60">交付 / 失败</span>
                <span>{{ formatTime(detail.delivery.delivered_at) }} · {{ formatTime(detail.delivery.failed_at) }}</span>
              </div>
              <ErrorNotice v-if="detail.delivery.error" :error="detail.delivery.error" title="交付失败原因" />
              <label class="flex items-center gap-1 text-xs">
                <input
                  type="checkbox"
                  class="checkbox checkbox-xs"
                  :checked="includeManifest"
                  :disabled="detail.delivery.status !== 'delivered'"
                  @change="toggleManifest"
                />
                包含规范清单 manifest_json（仅已交付交付可读取）
              </label>
              <details v-if="detail.manifest_json" class="text-xs">
                <summary class="cursor-pointer text-base-content/70">manifest_json</summary>
                <pre class="mt-1 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded bg-base-200 p-2 font-mono">{{ detail.manifest_json }}</pre>
              </details>
            </template>
          </template>
        </div>
      </div>
    </div>
  </section>
</template>
