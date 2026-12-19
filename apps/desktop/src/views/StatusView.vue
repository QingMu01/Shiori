<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/Badge.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import JsonDetails from "../components/JsonDetails.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { formatBytes, formatNumber, formatTime, parseCount } from "../core/format.ts";
import { newIdempotencyKey } from "../core/transport.ts";
import type { AdminServerInfo, GcResult } from "../core/types.ts";
import { connection } from "../stores/connection.ts";
import { POLL_INTERVAL_MS, events } from "../stores/events.ts";
import { notify, notifyError } from "../stores/notice.ts";

type ConfirmKind = "pause_derived" | "resume_derived" | "pause_index" | "resume_index" | "gc" | null;

const info = ref<AdminServerInfo | null>(connection.server);
const loader = useLoader();
// `server.info` only reports the full derived pause; the index switch is
// remembered from the toggle result until the next explicit change.
const indexPaused = ref<boolean | null>(null);
const gcAge = ref("0");
const gcResult = ref<GcResult | null>(null);
const confirm = reactive<{ kind: ConfirmKind }>({ kind: null });
const busy = ref(false);

const server = computed(() => info.value?.server ?? null);
const derivedPaused = computed(() => server.value?.derived_paused ?? null);

async function refresh(): Promise<void> {
  const result = await loader.run(() => api.adminServerInfo());
  if (!result) return;
  info.value = result;
  connection.server = result;
}

onMounted(() => {
  void refresh();
});

// Index generation and pause flags move with Core activity, so follow events.
watch(
  () => [events.generation, events.jobs, events.assets],
  () => {
    if (!events.inFlight) void refresh();
  },
);

const CONFIRM_TEXT: Record<Exclude<ConfirmKind, null>, { title: string; message: string; label: string; danger: boolean }> = {
  pause_derived: {
    title: "暂停派生处理",
    message: "暂停后预览生成、索引更新/重建与分析派发都会停止；权威命令和查询继续可用。确定暂停吗？",
    label: "暂停派生",
    danger: true,
  },
  resume_derived: {
    title: "恢复派生处理",
    message: "恢复后 worker 会重放积压的 outbox 并继续分析派发。确定恢复吗？",
    label: "恢复派生",
    danger: false,
  },
  pause_index: {
    title: "暂停索引消费",
    message: "暂停后 outbox 消费、搜索文档重建与预览派生生成停止；分析调度与查询向量调用不受影响。确定暂停吗？",
    label: "暂停索引",
    danger: true,
  },
  resume_index: {
    title: "恢复索引消费",
    message: "恢复后 worker 重放积压 outbox 并重建 search_documents。确定恢复吗？",
    label: "恢复索引",
    danger: false,
  },
  gc: {
    title: "执行垃圾回收",
    message: "将物理删除无引用的孤立 Blob、过期草稿与过期暂存文件；删除不可恢复。确定执行吗？",
    label: "执行 GC",
    danger: true,
  },
};

const confirmText = computed(() => (confirm.kind ? CONFIRM_TEXT[confirm.kind] : null));

async function runConfirmed(): Promise<void> {
  const kind = confirm.kind;
  if (!kind) return;
  busy.value = true;
  try {
    const key = newIdempotencyKey(`admin.maintenance.${kind}`);
    if (kind === "pause_derived") {
      const result = await api.adminPauseDerived(key);
      notify({ kind: "success", title: `派生处理已${result.derived_paused ? "暂停" : "恢复"}` });
    } else if (kind === "resume_derived") {
      const result = await api.adminResumeDerived(key);
      notify({ kind: "success", title: `派生处理已${result.derived_paused ? "暂停" : "恢复"}` });
    } else if (kind === "pause_index") {
      const result = await api.adminPauseIndex(key);
      indexPaused.value = result.index_paused;
      notify({ kind: "success", title: `索引消费已${result.index_paused ? "暂停" : "恢复"}` });
    } else if (kind === "resume_index") {
      const result = await api.adminResumeIndex(key);
      indexPaused.value = result.index_paused;
      notify({ kind: "success", title: `索引消费已${result.index_paused ? "暂停" : "恢复"}` });
    } else {
      const minAge = parseCount(gcAge.value);
      if (minAge === undefined) {
        notify({ kind: "warning", title: "最小保留秒数必须是非负整数" });
        return;
      }
      const result = await api.adminGc({ min_age_seconds: minAge }, key);
      gcResult.value = result;
      notify({ kind: "success", title: `GC 完成：删除 ${result.removed_blobs} 个 Blob` });
    }
    confirm.kind = null;
    await refresh();
  } catch (error) {
    notifyError("维护操作失败", error);
  } finally {
    busy.value = false;
  }
}

type InfoRow = { label: string; value: string; mono?: boolean };

const infoRows = computed<InfoRow[]>(() => {
  const value = server.value;
  if (!value) return [];
  return [
    { label: "Core 版本", value: value.server_version },
    { label: "协议 / API 版本", value: `${value.protocol_version} / ${value.api_version}` },
    { label: "库 ID", value: value.library_id, mono: true },
    { label: "库目录", value: info.value?.library_path ?? "—", mono: true },
    { label: "库 schema", value: String(value.library_schema_version) },
    { label: "启动时间", value: formatTime(value.started_at) },
    { label: "进程 PID", value: value.pid === undefined ? "—" : String(value.pid) },
    { label: "最新事件序号", value: value.event_seq === undefined ? "—" : formatNumber(value.event_seq) },
    { label: "索引代次", value: formatNumber(value.index_generation) },
    { label: "支持的活动资产类型", value: value.supported_asset_classes.join("、") },
    { label: "支持的预览类型", value: value.supported_preview_kinds.join("、") },
    { label: "请求 / 响应帧上限", value: `${formatBytes(value.max_request_bytes)} / ${formatBytes(value.max_response_bytes)}` },
  ];
});

const cursorRows = computed(() => [
  { label: "游标（after_seq）", value: formatNumber(events.afterSeq) },
  { label: "最新序号（latest_seq）", value: formatNumber(events.latestSeq) },
  { label: "最早可用序号", value: formatNumber(events.oldestAvailableSeq) },
  { label: "仍有未读事件", value: events.hasMore ? "是" : "否" },
  { label: "失效代次", value: formatNumber(events.generation) },
  { label: "缺口次数", value: formatNumber(events.gapCount) },
  { label: "轮询次数", value: formatNumber(events.polls) },
  { label: "上次轮询", value: formatTime(events.lastPollAt) },
  { label: "轮询间隔", value: `${POLL_INTERVAL_MS / 1000} 秒` },
  { label: "素材 / 集合 / 会话 / 任务 失效计数", value: `${events.assets} / ${events.collections} / ${events.sessions} / ${events.jobs}` },
]);
</script>

<template>
  <div class="mx-auto flex max-w-5xl flex-col gap-4">
    <ErrorNotice v-if="loader.error.value" :error="loader.error.value" title="读取服务器信息失败" />

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">连接与服务器</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="loader.loading.value" @click="refresh">
            刷新
          </button>
        </div>
        <div class="text-sm text-base-content/70">
          桌面窗口通过管理通道连接到 Core，拥有管理员权限；这里的操作都会写入审计。
        </div>
        <div class="grid gap-x-8 gap-y-1 text-sm sm:grid-cols-2">
          <div class="contents">
            <span class="text-base-content/60">运行时目录</span>
            <span class="font-mono break-all">{{ connection.runtimeDir || "—" }}</span>
          </div>
          <div v-for="row in infoRows" :key="row.label" class="contents">
            <span class="text-base-content/60">{{ row.label }}</span>
            <span :class="{ 'font-mono break-all': row.mono }">{{ row.value }}</span>
          </div>
        </div>
        <JsonDetails v-if="server" :value="server" label="查看完整 server.info" />
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">维护开关</h2>
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <span>派生处理：</span>
          <Badge v-if="derivedPaused === null" text="未知" tone="ghost" />
          <Badge v-else :text="derivedPaused ? '已暂停' : '运行中'" :tone="derivedPaused ? 'warning' : 'success'" />
          <button
            v-if="derivedPaused"
            type="button"
            class="btn btn-sm"
            :disabled="busy"
            @click="confirm.kind = 'resume_derived'"
          >
            恢复派生
          </button>
          <button v-else type="button" class="btn btn-sm btn-outline" :disabled="busy" @click="confirm.kind = 'pause_derived'">
            暂停派生
          </button>
        </div>
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <span>索引消费：</span>
          <Badge v-if="indexPaused === null" text="切换后显示" tone="ghost" />
          <Badge v-else :text="indexPaused ? '已暂停' : '运行中'" :tone="indexPaused ? 'warning' : 'success'" />
          <button
            v-if="indexPaused"
            type="button"
            class="btn btn-sm"
            :disabled="busy"
            @click="confirm.kind = 'resume_index'"
          >
            恢复索引消费
          </button>
          <button v-else type="button" class="btn btn-sm btn-outline" :disabled="busy" @click="confirm.kind = 'pause_index'">
            暂停索引消费
          </button>
        </div>
        <div class="flex flex-wrap items-end gap-2 text-sm">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">GC 最小保留秒数</span>
            <input v-model="gcAge" class="input input-sm w-32" inputmode="numeric" />
          </label>
          <button type="button" class="btn btn-sm btn-outline btn-error" :disabled="busy" @click="confirm.kind = 'gc'">
            执行垃圾回收
          </button>
        </div>
        <div v-if="gcResult" class="rounded bg-base-200 p-3 text-sm">
          <div class="font-medium">最近一次 GC</div>
          <div>删除 Blob {{ gcResult.removed_blobs }} 个（{{ formatBytes(gcResult.removed_bytes) }}），清理暂存文件 {{ gcResult.removed_tmp_files }} 个。</div>
          <JsonDetails :value="gcResult.removed_blob_hashes" label="已删除的 Blob 哈希" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">事件游标</h2>
        <div class="text-sm text-base-content/70">
          每隔 {{ POLL_INTERVAL_MS / 1000 }} 秒用上一游标读取事件流；出现缺口时递增失效代次，各视图据此重读自己的读模型。
        </div>
        <ErrorNotice v-if="events.error" :error="events.error" title="读取事件失败" compact />
        <div class="grid gap-x-8 gap-y-1 text-sm sm:grid-cols-2">
          <div v-for="row in cursorRows" :key="row.label" class="contents">
            <span class="text-base-content/60">{{ row.label }}</span>
            <span class="tabular-nums">{{ row.value }}</span>
          </div>
          <span class="text-base-content/60">状态</span>
          <span>{{ events.running ? (events.inFlight ? "轮询中" : "等待下次轮询") : "已停止" }}</span>
        </div>
      </div>
    </section>

    <ConfirmDialog
      :open="confirmText !== null"
      :title="confirmText?.title ?? ''"
      :message="confirmText?.message"
      :confirm-label="confirmText?.label"
      :danger="confirmText?.danger"
      :busy="busy"
      @confirm="runConfirmed"
      @cancel="confirm.kind = null"
    />
  </div>
</template>
