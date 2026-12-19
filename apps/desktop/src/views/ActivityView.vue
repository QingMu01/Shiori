<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";

import Badge from "../components/Badge.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import JsonDetails from "../components/JsonDetails.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { formatNumber, formatTime, shortId } from "../core/format.ts";
import {
  APPROVAL_ACTION_LABELS,
  APPROVAL_DECISION_LABELS,
  APPROVAL_STATUS_LABELS,
  DELIVERY_STATUS_LABELS,
  EVENT_LABELS,
  JOB_STATUS_LABELS,
  OUTPUT_SCOPE_ACTION_LABELS,
  SESSION_STATUS_LABELS,
  label,
  reasonLabel,
} from "../core/labels.ts";
import type { AuditEventView, Event } from "../core/types.ts";
import { events } from "../stores/events.ts";

// --- live event stream -------------------------------------------------------

const streamFilter = ref("");
const follow = ref(true);
const streamBox = ref<HTMLElement | null>(null);
const expandedEvents = reactive(new Set<number>());

const filteredEvents = computed(() => {
  const needle = streamFilter.value.trim().toLowerCase();
  if (!needle) return events.recent;
  return events.recent.filter(
    (event) =>
      event.event_type.toLowerCase().includes(needle) ||
      String(event.seq).includes(needle) ||
      JSON.stringify(event.data).toLowerCase().includes(needle),
  );
});

// Keep the newest line visible unless the operator scrolled away.
watch(
  () => events.recent.length,
  async () => {
    if (!follow.value) return;
    await new Promise((resolve) => setTimeout(resolve, 0));
    const box = streamBox.value;
    if (box) box.scrollTop = box.scrollHeight;
  },
);

const EVENT_STATUS_LABELS: Record<string, string> = {
  ...JOB_STATUS_LABELS,
  ...APPROVAL_STATUS_LABELS,
  ...SESSION_STATUS_LABELS,
  ...DELIVERY_STATUS_LABELS,
};

function eventTone(eventType: string): "primary" | "info" | "warning" | "success" | "error" | "neutral" {
  if (eventType.startsWith("asset.")) return "primary";
  if (eventType === "job.updated") return "info";
  if (eventType.startsWith("approval.")) return "warning";
  if (eventType === "export.delivered" || eventType === "library.restored") return "success";
  if (eventType === "export.failed") return "error";
  if (eventType.startsWith("output_root.") || eventType === "session.output_scope_changed") return "info";
  return "neutral";
}

function eventSummary(event: Event): string {
  const data = event.data;
  const parts: string[] = [];
  const text = (key: string): string | undefined => (typeof data[key] === "string" ? (data[key] as string) : undefined);
  const asset = text("asset_id");
  if (asset) parts.push(`资产 ${shortId(asset)}`);
  const collection = text("collection_id");
  if (collection) parts.push(`集合 ${shortId(collection)}`);
  const job = text("job_id");
  if (job) parts.push(`任务 ${shortId(job)}`);
  const session = text("session_id");
  if (session) parts.push(`会话 ${shortId(session)}`);
  const delivery = text("delivery_id");
  if (delivery) parts.push(`交付 ${shortId(delivery)}`);
  const approval = text("approval_id");
  if (approval) parts.push(`审批 ${shortId(approval)}`);
  const root = text("root_id") ?? text("output_root_id");
  if (root) parts.push(`输出根 ${shortId(root)}`);
  const backup = text("backup_id");
  if (backup) parts.push(`备份 ${shortId(backup)}`);
  const action = text("action");
  if (action) {
    parts.push(`动作 ${OUTPUT_SCOPE_ACTION_LABELS[action] ?? label(APPROVAL_ACTION_LABELS, action)}`);
  }
  const decision = text("decision");
  if (decision) parts.push(`决定 ${label(APPROVAL_DECISION_LABELS, decision)}`);
  const relativePath = text("target_relative_path");
  if (relativePath) parts.push(`路径 ${relativePath}`);
  const manifest = text("manifest_sha256");
  if (manifest) parts.push(`清单 ${shortId(manifest)}`);
  const reason = text("reason");
  if (reason) parts.push(`原因 ${reasonLabel(reason)}`);
  const labelText = text("label");
  if (labelText) parts.push(`标签 ${labelText}`);
  for (const key of ["status", "tier", "name"]) {
    const value = text(key);
    if (value) {
      parts.push(key === "status" ? label(EVENT_STATUS_LABELS, value) : value);
    }
  }
  if (typeof data.metadata_revision === "number") parts.push(`修订 ${data.metadata_revision}`);
  for (const key of ["changed_fields", "fields"]) {
    const list = data[key];
    if (Array.isArray(list)) parts.push(`${key === "fields" ? "字段" : "变更"} ${list.join(",")}`);
  }
  return parts.join(" · ");
}

// --- audit -------------------------------------------------------------------

const auditFilters = reactive({
  limit: "100",
  asset_id: "",
  session_id: "",
  command: "",
  result: "" as "" | "ok" | "error",
});
const auditRows = ref<AuditEventView[]>([]);
const auditLoader = useLoader();
const auditNextSeq = ref(0);
const auditHasMore = ref(false);
const auditPage = ref(0);
const expandedAudit = reactive(new Set<number>());
const lastAuditActivity = ref(events.generation);

function auditParams(afterSeq: number): Record<string, unknown> {
  const params: Record<string, unknown> = { after_seq: afterSeq, limit: Number(auditFilters.limit) };
  if (auditFilters.asset_id.trim()) params.asset_id = auditFilters.asset_id.trim();
  if (auditFilters.session_id.trim()) params.session_id = auditFilters.session_id.trim();
  if (auditFilters.command.trim()) params.command = auditFilters.command.trim();
  if (auditFilters.result) params.result = auditFilters.result;
  return params;
}

async function loadAudit(afterSeq: number, page: number): Promise<void> {
  const result = await auditLoader.run(() => api.adminAuditRead(auditParams(afterSeq)));
  if (!result) return;
  auditRows.value = result.events;
  auditNextSeq.value = result.next_seq;
  auditHasMore.value = result.has_more;
  auditPage.value = page;
  lastAuditActivity.value = events.generation;
}

const activitySinceLoad = computed(() => events.generation !== lastAuditActivity.value);
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-2">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between gap-2">
          <h2 class="card-title text-base">实时事件流</h2>
          <label class="flex items-center gap-2 text-xs">
            <input v-model="follow" type="checkbox" class="toggle toggle-sm" />
            跟随最新
          </label>
        </div>
        <div class="flex flex-wrap items-center gap-2 text-xs text-base-content/60">
          <span>游标 {{ formatNumber(events.afterSeq) }} / {{ formatNumber(events.latestSeq) }}</span>
          <span>失效代次 {{ formatNumber(events.generation) }}</span>
          <span v-if="events.gapCount > 0" class="text-warning">缺口 {{ formatNumber(events.gapCount) }} 次</span>
          <input v-model="streamFilter" class="input input-sm ml-auto w-48" placeholder="按类型 / 序号 / 内容筛选" />
        </div>
        <ErrorNotice v-if="events.error" :error="events.error" title="读取事件失败" compact />
        <div ref="streamBox" class="h-[36rem] overflow-auto rounded border border-base-300 bg-base-200 text-xs">
          <div v-if="filteredEvents.length === 0" class="p-4 text-base-content/60">暂无事件。</div>
          <div v-for="event in filteredEvents" :key="event.seq" class="border-b border-base-300 px-2 py-1">
            <button type="button" class="flex w-full items-start gap-2 text-left hover:bg-base-300/40" @click="expandedEvents.has(event.seq) ? expandedEvents.delete(event.seq) : expandedEvents.add(event.seq)">
              <span class="w-14 shrink-0 font-mono tabular-nums text-base-content/60">{{ event.seq }}</span>
              <span class="w-32 shrink-0 text-base-content/60 sm:w-40">{{ formatTime(event.at) }}</span>
              <span class="min-w-0 flex-1">
                <Badge :text="label(EVENT_LABELS, event.event_type)" :tone="eventTone(event.event_type)" />
                <span class="ml-1 break-all">{{ eventSummary(event) }}</span>
              </span>
            </button>
            <div v-if="expandedEvents.has(event.seq)" class="bg-base-300/30 px-2 py-1">
              <JsonDetails :value="event" label="事件 JSON" />
            </div>
          </div>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between gap-2">
          <h2 class="card-title text-base">审计</h2>
          <span v-if="activitySinceLoad" class="badge badge-info badge-sm">Core 有新活动，可刷新</span>
        </div>
        <div class="text-xs text-base-content/60">
          审计只追加；读取审计本身会写入一条 <code class="rounded bg-base-200 px-1">admin.audit.read</code> 记录，因此这里不会自动轮询。
        </div>
        <form class="grid gap-2 text-sm sm:grid-cols-2" @submit.prevent="loadAudit(0, 0)">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">资产 ID</span>
            <input v-model="auditFilters.asset_id" class="input input-sm font-mono" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">会话 ID</span>
            <input v-model="auditFilters.session_id" class="input input-sm font-mono" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">命令（精确匹配）</span>
            <input v-model="auditFilters.command" class="input input-sm font-mono" placeholder="assets.update_metadata" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">结果</span>
            <select v-model="auditFilters.result" class="select select-sm">
              <option value="">全部</option>
              <option value="ok">成功</option>
              <option value="error">失败</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">每页条数（1–500）</span>
            <input v-model="auditFilters.limit" class="input input-sm" inputmode="numeric" />
          </label>
          <div class="flex items-end gap-2">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="auditLoader.loading.value">从最早查询</button>
            <button type="button" class="btn btn-sm" :disabled="!auditHasMore || auditLoader.loading.value" @click="loadAudit(auditNextSeq, auditPage + 1)">
              下一页
            </button>
          </div>
        </form>
        <ErrorNotice v-if="auditLoader.error.value" :error="auditLoader.error.value" title="读取审计失败" />
        <div class="text-xs text-base-content/60">
          第 {{ auditPage + 1 }} 页 · 本页 {{ auditRows.length }} 条 · 下一页从 seq {{ formatNumber(auditNextSeq) }} 继续
        </div>
        <div class="h-[30rem] overflow-auto rounded border border-base-300">
          <table class="table table-sm table-pin-header">
            <thead>
              <tr>
                <th>seq</th>
                <th>时间</th>
                <th>主体</th>
                <th>命令</th>
                <th>资源</th>
                <th>结果</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="row in auditRows" :key="row.seq" class="hover">
                <td class="font-mono text-xs">{{ row.seq }}</td>
                <td class="text-xs">{{ formatTime(row.at) }}</td>
                <td class="text-xs">
                  <div>{{ row.principal ? `${row.principal.kind}:${row.principal.id}` : "—" }}</div>
                  <div v-if="row.session_id" class="font-mono text-base-content/60">{{ shortId(row.session_id) }}{{ row.adapter ? ` · ${row.adapter}` : "" }}</div>
                </td>
                <td class="font-mono text-xs">{{ row.command }}</td>
                <td class="font-mono text-xs break-all">{{ row.resource ?? "—" }}</td>
                <td>
                  <button type="button" class="flex items-center gap-1" @click="expandedAudit.has(row.seq) ? expandedAudit.delete(row.seq) : expandedAudit.add(row.seq)">
                    <Badge :text="row.result === 'ok' ? '成功' : '失败'" :tone="row.result === 'ok' ? 'success' : 'error'" />
                    <span v-if="row.error_code" class="font-mono text-xs text-error">{{ row.error_code }}</span>
                    <span class="text-base-content/40">{{ expandedAudit.has(row.seq) ? "▼" : "▶" }}</span>
                  </button>
                  <div v-if="expandedAudit.has(row.seq)" class="mt-1 w-64">
                    <div class="font-mono text-xs text-base-content/60">request {{ row.request_id ?? "—" }}</div>
                    <JsonDetails :value="row.detail" label="差异摘要 / 详情" />
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>
  </div>
</template>
