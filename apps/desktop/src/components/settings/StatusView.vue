<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import JsonDetails from "../ui/JsonDetails.vue";
import { useLoader } from "../../composables/useLoader.ts";
import { api } from "../../core/api.ts";
import { formatBytes, formatNumber, formatTime, parseCount } from "../../core/format.ts";
import {
  JOB_FINDING_LABELS,
  JOB_KIND_LABELS,
  JOB_STATUS_LABELS,
  label,
} from "../../core/labels.ts";
import {
  searchServiceEndpointLabel,
  searchServiceSnapshotSummary,
  searchServiceStateLabel,
} from "../../core/searchService.ts";
import { getActiveLibraryId, makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  AdminServerInfo,
  ApiError,
  CoreStatus,
  DiagnoseJobsParams,
  GcResult,
  JobDiagnoseResult,
  RebuildIndexResult,
  SearchServiceStatus,
} from "../../core/types/index.ts";
import {
  connection,
  libraryDisplayName,
  restartCore as restartLegacyCore,
  stopCore,
} from "../../stores/connection.ts";
import {
  refreshCoreList,
  refreshWorkspaceStatus,
  restartLibraryCoreAction,
  startLibraryCoreAction,
  stopLibraryCoreAction,
  workspace,
} from "../../stores/workspace.ts";
import { POLL_INTERVAL_MS, events } from "../../stores/events.ts";
import { openJob } from "../../stores/navigation.ts";
import { notify, notifyError } from "../../stores/notice.ts";

type ConfirmKind =
  | "pause_derived"
  | "resume_derived"
  | "pause_index"
  | "resume_index"
  | "gc"
  | "rebuild_index"
  | "stop_core"
  | "restart_core"
  | null;

const info = ref<AdminServerInfo | null>(connection.server);
const searchService = ref<SearchServiceStatus | null>(null);
const searchServiceError = ref<ApiError | null>(null);
const loader = useLoader();
// `server.info` only reports the full derived pause; the index switch is
// remembered from the toggle result until the next explicit change.
const indexPaused = ref<boolean | null>(null);
const gcAge = ref("0");
const gcResult = ref<GcResult | null>(null);
const rebuildScope = ref<"all" | "search">("all");
const rebuildResult = ref<RebuildIndexResult | null>(null);
const rebuildError = ref<ApiError | null>(null);
const lifecycleError = ref<ApiError | null>(null);
const diagnoseJobId = ref("");
const diagnoseStale = ref("300");
const diagnoseLimit = ref("50");
const diagnoseLoading = ref(false);
const diagnoseError = ref<ApiError | null>(null);
const diagnoseResult = ref<JobDiagnoseResult | null>(null);
const confirm = reactive<{ kind: ConfirmKind; libraryId?: string | null }>({ kind: null });
const coreTargetId = ref<string | null>(null);
const busy = ref(false);
const activeCoreStatus = ref<CoreStatus | null>(null);
const coreActionError = ref<ApiError | null>(null);

const libraryId = () => getActiveLibraryId() ?? undefined;
const activeLibraryLabel = computed(() => {
  const name = connection.activeLibraryName?.trim();
  const alias = connection.activeLibraryAlias?.trim();
  if (name && alias) return `${name}（${alias}）`;
  return name || alias || libraryDisplayName.value;
});
const coreRows = computed(() => workspace.cores);

function requestCoreConfirm(kind: "stop_core" | "restart_core", libraryId: string | null | undefined): void {
  const id = libraryId ?? null;
  coreTargetId.value = id;
  confirm.libraryId = id;
  confirm.kind = kind;
}

function startRowCore(libraryId: string | null | undefined): void {
  const id = libraryId?.trim();
  if (!id) return;
  coreActionError.value = null;
  void startLibraryCoreAction(id).catch((error) => {
    coreActionError.value = normalizeError(error);
  });
}
const showCoreList = computed(() => workspace.cores.length > 0 || workspace.activeWorkspaceId !== null);

const server = computed(() => info.value?.server ?? null);
const derivedPaused = computed(() => server.value?.derived_paused ?? null);

async function refreshSearchService(): Promise<void> {
  searchServiceError.value = null;
  try {
    searchService.value = await api.adminSearchServiceGet({}, libraryId());
  } catch (error) {
    searchServiceError.value = normalizeError(error);
  }
}

async function refreshCoreStatus(): Promise<void> {
  const id = connection.activeLibraryId ?? undefined;
  if (!id) {
    activeCoreStatus.value = null;
    return;
  }
  try {
    activeCoreStatus.value = await api.coreStatus(id);
  } catch {
    activeCoreStatus.value = null;
  }
}

async function refreshCores(): Promise<void> {
  await Promise.all([refreshCoreList(), refreshWorkspaceStatus(), refreshCoreStatus()]);
}

async function refresh(): Promise<void> {
  const result = await loader.run(() => api.adminServerInfo(libraryId()));
  if (!result) {
    void refreshCores();
    return;
  }
  info.value = result;
  connection.server = result;
  void refreshSearchService();
  void refreshCores();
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
    message: "将物理删除无引用的孤立 Blob、过期草稿与过期暂存文件（包括终态交付的导出暂存目录）；删除不可恢复。确定执行吗？",
    label: "执行 GC",
    danger: true,
  },
  rebuild_index: {
    title: "重建索引与派生",
    message: "将清空搜索文档、派生输出/预览缓存并安排从权威内容异步重建；scope=all 还会清空分析单元、结果与向量。权威资产、版本、元数据、交付、审批与上传会话保留。派生或索引消费暂停时 Core 会拒绝该操作。确定重建吗？",
    label: "重建索引",
    danger: true,
  },
  stop_core: {
    title: "停止 Core",
    message: "将通过管理通道调用 admin.shutdown，只停止目标素材库的 Core 并等待其结束已提交的请求后退出；其他库的 Core 与桌面托管的 MCP 端点不会被全局停止。停止当前活动库后界面会显示离线状态并可手动启动。正在进行的目标库 AI 会话与任务也会中止。确定停止吗？",
    label: "停止 Core",
    danger: true,
  },
  restart_core: {
    title: "重启 Core",
    message: "将先停止目标素材库的 Core 并等待端点消失，再以相同或缓存的库目录/运行时目录启动新的独立 shiori-core 进程；其他库的 Core 不受影响。重启不会删除权威数据，但会中断目标库进行中的请求。确定重启吗？",
    label: "重启 Core",
    danger: false,
  },
};

const confirmText = computed(() => (confirm.kind ? CONFIRM_TEXT[confirm.kind] : null));

async function runConfirmed(): Promise<void> {
  const kind = confirm.kind;
  const targetId = confirm.libraryId ?? coreTargetId.value ?? null;
  if (!kind) return;
  confirm.kind = null;
  busy.value = true;
  if (kind === "stop_core" || kind === "restart_core") lifecycleError.value = null;
  try {
    const key = newIdempotencyKey(`admin.maintenance.${kind}`);
    if (kind === "stop_core") {
      if (targetId) {
        await stopLibraryCoreAction(targetId);
      } else {
        await stopCore();
      }
      notify({ kind: "success", title: targetId ? "目标素材库 Core 已停止" : "Core 已停止" });
      await refreshCores();
      return;
    } else if (kind === "restart_core") {
      if (targetId) {
        await restartLibraryCoreAction(targetId);
      } else {
        const libraryDir = info.value?.library_path ?? connection.server?.library_path;
        const runtimeDir = connection.runtimeDir || info.value?.runtime_dir;
        await restartLegacyCore(libraryDir || undefined, runtimeDir || undefined);
      }
      await refresh();
      notify({ kind: "success", title: targetId ? "目标素材库 Core 已重启" : "Core 已重启" });
      return;
    } else if (kind === "pause_derived") {
      const result = await api.adminPauseDerived(key, libraryId());
      notify({ kind: "success", title: `派生处理已${result.derived_paused ? "暂停" : "恢复"}` });
    } else if (kind === "resume_derived") {
      const result = await api.adminResumeDerived(key, libraryId());
      notify({ kind: "success", title: `派生处理已${result.derived_paused ? "暂停" : "恢复"}` });
    } else if (kind === "pause_index") {
      const result = await api.adminPauseIndex(key, libraryId());
      indexPaused.value = result.index_paused;
      notify({ kind: "success", title: `索引消费已${result.index_paused ? "暂停" : "恢复"}` });
    } else if (kind === "resume_index") {
      const result = await api.adminResumeIndex(key, libraryId());
      indexPaused.value = result.index_paused;
      notify({ kind: "success", title: `索引消费已${result.index_paused ? "暂停" : "恢复"}` });
    } else if (kind === "rebuild_index") {
      rebuildError.value = null;
      rebuildResult.value = null;
      const result = await api.adminRebuildIndex({ scope: rebuildScope.value }, key, libraryId());
      rebuildResult.value = result;
      notify({
        kind: "success",
        title: `索引重建已开始（${result.scope}）：清理搜索文档 ${result.cleared_search_documents} 条`,
      });
    } else {
      const minAge = parseCount(gcAge.value);
      if (minAge === undefined) {
        notify({ kind: "warning", title: "最小保留秒数必须是非负整数" });
        return;
      }
      const result = await api.adminGc({ min_age_seconds: minAge }, key, libraryId());
      gcResult.value = result;
      notify({ kind: "success", title: `GC 完成：删除 ${result.removed_blobs} 个 Blob` });
    }
    await refresh();
  } catch (error) {
    if (kind === "rebuild_index") {
      rebuildError.value = normalizeError(error);
    } else if (kind === "stop_core" || kind === "restart_core") {
      lifecycleError.value = normalizeError(error);
    }
    const failureTitle =
      kind === "stop_core"
        ? "停止 Core 失败"
        : kind === "restart_core"
          ? "重启 Core 失败"
          : "维护操作失败";
    notifyError(failureTitle, error);
  } finally {
    busy.value = false;
  }
}

async function runDiagnose(): Promise<void> {
  diagnoseError.value = null;
  diagnoseResult.value = null;
  const params: DiagnoseJobsParams = {};
  const jobId = diagnoseJobId.value.trim();
  if (jobId) params.job_id = jobId;
  const stale = parseCount(diagnoseStale.value);
  if (stale === undefined) {
    diagnoseError.value = makeError("invalid_request", "stale_after_seconds 必须是非负整数。", {
      field: "stale_after_seconds",
      reason: "invalid_type",
    });
    return;
  }
  const limit = parseCount(diagnoseLimit.value);
  if (limit === undefined) {
    diagnoseError.value = makeError("invalid_request", "limit 必须是非负整数。", {
      field: "limit",
      reason: "invalid_type",
    });
    return;
  }
  params.stale_after_seconds = stale;
  params.limit = limit;
  diagnoseLoading.value = true;
  try {
    diagnoseResult.value = await api.adminJobsDiagnose(params, libraryId());
  } catch (caught) {
    diagnoseError.value = normalizeError(caught);
  } finally {
    diagnoseLoading.value = false;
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
  <div class="flex min-w-0 flex-col gap-4">
    <ErrorNotice v-if="loader.error.value" :error="loader.error.value" title="读取服务器信息失败" />

    <div class="rounded-box border border-base-300 bg-base-100 px-3 py-2 text-xs text-base-content/70">
      当前活动素材库：<span class="font-medium text-base-content">{{ activeLibraryLabel }}</span>
      <span v-if="connection.activeLibraryId" class="ml-2 font-mono text-base-content/60">{{ connection.activeLibraryId }}</span>
      <span class="ml-2">本页的服务器信息、搜索服务、维护与诊断均针对该活动素材库；切换素材库后请重新查看。</span>
    </div>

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
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">独立只读检索服务</h2>
          <button
            type="button"
            class="btn btn-ghost btn-xs"
            :disabled="loader.loading.value"
            @click="refreshSearchService"
          >
            刷新
          </button>
        </div>
        <div class="text-xs text-base-content/60">
          仅只读展示可选检索服务（<code class="rounded bg-base-200 px-1">shiori-search</code>）的配置与派生快照状态；修改配置或重建快照请使用 CLI
          <code class="rounded bg-base-200 px-1">shiori search-service set|sync</code> 或管理 API。默认关闭时检索完全在 Core 内完成。
        </div>
        <ErrorNotice v-if="searchServiceError" :error="searchServiceError" title="读取搜索服务状态失败" />
        <template v-if="searchService">
          <div class="flex flex-wrap items-center gap-2 text-sm">
            <Badge :text="searchServiceStateLabel(searchService)" :tone="searchService.enabled ? 'success' : 'ghost'" />
            <Badge
              :text="searchServiceSnapshotSummary(searchService)"
              :tone="searchService.enabled ? (searchService.snapshot_valid && searchService.snapshot_in_sync ? 'success' : 'warning') : 'ghost'"
            />
            <span class="text-base-content/60">endpoint</span>
            <span class="font-mono break-all">{{ searchServiceEndpointLabel(searchService) }}</span>
          </div>
          <div class="grid gap-x-8 gap-y-1 text-sm sm:grid-cols-2">
            <div class="contents">
              <span class="text-base-content/60">快照路径</span>
              <span class="font-mono break-all">{{ searchService.snapshot_path }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">文档数</span>
              <span>{{ formatNumber(searchService.snapshot_document_count) }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">当前索引代次</span>
              <span>{{ formatNumber(searchService.current_index_generation) }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">快照索引代次</span>
              <span>{{ searchService.snapshot_index_generation === undefined ? "—" : formatNumber(searchService.snapshot_index_generation) }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">快照生成时间</span>
              <span>{{ searchService.snapshot_generated_at ? formatTime(searchService.snapshot_generated_at) : "—" }}</span>
            </div>
            <div class="contents">
              <span class="text-base-content/60">快照 SHA-256</span>
              <span class="font-mono break-all">{{ searchService.snapshot_sha256 ?? "—" }}</span>
            </div>
          </div>
          <JsonDetails :value="searchService" label="查看 SearchServiceStatus JSON" />
        </template>
        <div v-else-if="!searchServiceError" class="text-xs text-base-content/60">尚未读取搜索服务状态。</div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">Core 进程</h2>
        <div class="text-xs text-base-content/60">
          Core 是独立进程：关闭桌面窗口后它仍会在后台运行，AI 会话和后台任务不受影响。停止或重启会经管理通道调用
          <code class="rounded bg-base-200 px-1">admin.shutdown</code> 并管理独立的
          <code class="rounded bg-base-200 px-1">shiori-core</code> 进程，不会直接访问数据库、Blob 或索引；停止会中断正在进行的 AI 会话与任务，界面会回到打开素材库的界面，可重新启动 Core。
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="btn btn-sm btn-outline btn-error"
            :disabled="busy || !connection.server"
            @click="requestCoreConfirm('stop_core', connection.activeLibraryId)"
          >
            停止当前库 Core…
          </button>
          <button
            type="button"
            class="btn btn-sm btn-outline"
            :disabled="busy"
            @click="requestCoreConfirm('restart_core', connection.activeLibraryId)"
          >
            重启当前库 Core…
          </button>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="loader.loading.value" @click="refreshCores">
            刷新 Core 列表
          </button>
          <span v-if="connection.status === 'degraded'" class="text-xs text-warning">
            当前素材库 Core 离线或连接已中断；可在下方列表启动，重启会使用缓存的库目录与运行时目录尝试恢复。
          </span>
        </div>
        <ErrorNotice v-if="lifecycleError" :error="lifecycleError" title="Core 生命周期操作失败" />
        <ErrorNotice v-if="coreActionError" :error="coreActionError" title="Core 操作失败" compact />
        <ErrorNotice v-if="workspace.coreError" :error="workspace.coreError" title="Core 状态读取失败" compact />

        <div v-if="showCoreList" class="overflow-x-auto">
          <table class="table table-xs">
            <thead>
              <tr>
                <th>素材库</th>
                <th>状态</th>
                <th>活动</th>
                <th>运行时目录</th>
                <th>PID / Schema</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="coreRows.length === 0">
                <td colspan="6" class="text-base-content/60">尚未读取到已注册库的 Core 状态。</td>
              </tr>
              <tr v-for="core in coreRows" :key="core.library_id ?? core.runtime_dir">
                <td>
                  <div class="font-medium">{{ core.alias || core.library_id || "（未注册）" }}</div>
                  <div class="font-mono text-[10px] text-base-content/60" :title="core.library_dir ?? ''">
                    {{ core.library_id || core.runtime_dir }}
                  </div>
                </td>
                <td>
                  <Badge :text="core.online ? '在线' : '离线'" :tone="core.online ? 'success' : 'error'" />
                  <div v-if="core.error" class="mt-0.5 max-w-56 text-[11px] text-error">{{ core.error }}</div>
                </td>
                <td>
                  <Badge v-if="core.active" text="当前" tone="primary" />
                  <Badge v-if="core.owned" text="桌面启动" tone="ghost" />
                </td>
                <td class="max-w-56 truncate font-mono text-[11px]" :title="core.runtime_dir">{{ core.runtime_dir }}</td>
                <td class="text-[11px]">
                  {{ core.pid ?? "—" }} / {{ core.schema_version ? `v${core.schema_version}` : "—" }}
                </td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <button
                      v-if="!core.online && core.library_id"
                      type="button"
                      class="btn btn-primary btn-xs"
                      :disabled="busy"
                      @click="startRowCore(core.library_id)"
                    >
                      启动
                    </button>
                    <button
                      v-if="core.online && core.library_id"
                      type="button"
                      class="btn btn-outline btn-error btn-xs"
                      :disabled="busy"
                      @click="requestCoreConfirm('stop_core', core.library_id)"
                    >
                      停止
                    </button>
                    <button
                      v-if="core.library_id"
                      type="button"
                      class="btn btn-outline btn-xs"
                      :disabled="busy"
                      @click="requestCoreConfirm('restart_core', core.library_id)"
                    >
                      重启
                    </button>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <div v-if="activeCoreStatus" class="text-xs text-base-content/60">
          当前活动库 Core：{{ activeCoreStatus.online ? "在线" : "离线" }}
          <template v-if="activeCoreStatus.pid"> · PID {{ activeCoreStatus.pid }}</template>
          <template v-if="activeCoreStatus.schema_version"> · schema v{{ activeCoreStatus.schema_version }}</template>
          <template v-if="activeCoreStatus.runtime_dir"> · 运行时 <span class="font-mono">{{ activeCoreStatus.runtime_dir }}</span></template>
        </div>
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
          <div>删除 Blob {{ gcResult.removed_blobs }} 个（{{ formatBytes(gcResult.removed_bytes) }}），清理暂存文件 {{ gcResult.removed_tmp_files }} 个<template v-if="gcResult.removed_export_staging !== undefined">，清理导出暂存目录 {{ gcResult.removed_export_staging }} 个</template>。</div>
          <JsonDetails :value="gcResult.removed_blob_hashes" label="已删除的 Blob 哈希" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">索引重建</h2>
        <div class="text-xs text-base-content/60">
          清理派生搜索文档、派生输出、预览/向量缓存与旧派生 outbox，再为活跃资产当前版本安排重建；<code class="rounded bg-base-200 px-1">scope</code> 为
          <code class="rounded bg-base-200 px-1">all</code> 时同时清空分析单元/结果/向量，<code class="rounded bg-base-200 px-1">search</code> 保留分析结果只重建搜索与派生特征。权威资产/版本/元数据与交付/审批不受影响。
        </div>
        <div class="flex flex-wrap items-end gap-2 text-sm">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">范围 scope</span>
            <select v-model="rebuildScope" class="select select-sm">
              <option value="all">all（搜索 + 分析派生）</option>
              <option value="search">search（仅搜索与派生输出）</option>
            </select>
          </label>
          <button type="button" class="btn btn-sm btn-outline btn-error" :disabled="busy" @click="confirm.kind = 'rebuild_index'">
            <span v-if="busy" class="loading loading-spinner loading-xs"></span>
            重建索引…
          </button>
          <span v-if="derivedPaused || indexPaused" class="pb-1 text-xs text-warning">派生处理或索引消费已暂停，Core 会以冲突拒绝对应重建；请先恢复。</span>
        </div>
        <ErrorNotice v-if="rebuildError" :error="rebuildError" title="索引重建失败" />
        <div v-if="rebuildResult" class="rounded bg-base-200 p-3 text-xs">
          <div class="mb-1 flex flex-wrap items-center gap-2">
            <Badge :text="`scope=${rebuildResult.scope}`" tone="ghost" />
            <Badge
              :text="rebuildResult.search_documents_reconcile ? '待协调器重建搜索文档' : '搜索协调已完成'"
              :tone="rebuildResult.search_documents_reconcile ? 'warning' : 'success'"
            />
            <span>索引代次 {{ formatNumber(rebuildResult.index_generation) }}</span>
          </div>
          <div class="grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-3">
            <span class="text-base-content/60">清理搜索文档</span><span>{{ rebuildResult.cleared_search_documents }}</span>
            <span class="text-base-content/60">清理派生输出</span><span>{{ rebuildResult.cleared_derived_outputs }}</span>
            <span class="text-base-content/60">清理 outbox</span><span>{{ rebuildResult.cleared_outbox_entries }}</span>
            <span class="text-base-content/60">删除预览缓存文件</span><span>{{ rebuildResult.removed_preview_files }}</span>
            <span class="text-base-content/60">清理分析单元 / 结果 / 向量</span>
            <span>{{ rebuildResult.cleared_analysis_units }} / {{ rebuildResult.cleared_analysis_results }} / {{ rebuildResult.cleared_analysis_vectors }}</span>
            <span class="text-base-content/60">安排版本统计 / 预览</span>
            <span>{{ rebuildResult.scheduled_version_stats }} / {{ rebuildResult.scheduled_previews }}</span>
          </div>
          <JsonDetails :value="rebuildResult" label="查看 RebuildIndexResult JSON" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">任务诊断</h2>
        <div class="text-xs text-base-content/60">
          只读汇总队列、outbox 积压、搜索协调标记、已注册 runner 与卡住/重试/暂停等发现；提供 job_id 时查询该任务（含终态）。
        </div>
        <form class="flex flex-wrap items-end gap-2 text-sm" @submit.prevent="runDiagnose">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">任务 ID（可选）</span>
            <input v-model="diagnoseJobId" class="input input-sm w-72 max-w-full font-mono" placeholder="留空列出非终态任务" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">stale_after_seconds（1–86400）</span>
            <input v-model="diagnoseStale" class="input input-sm w-28" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">limit（1–200）</span>
            <input v-model="diagnoseLimit" class="input input-sm w-24" inputmode="numeric" />
          </label>
          <button type="submit" class="btn btn-sm" :disabled="diagnoseLoading">
            <span v-if="diagnoseLoading" class="loading loading-spinner loading-xs"></span>
            诊断
          </button>
        </form>
        <ErrorNotice v-if="diagnoseError" :error="diagnoseError" title="任务诊断失败" />
        <div v-if="diagnoseResult" class="flex flex-col gap-3 text-xs">
          <div class="grid grid-cols-2 gap-x-4 gap-y-1 sm:grid-cols-4">
            <span class="text-base-content/60">Core 版本</span><span>{{ diagnoseResult.server.server_version }}</span>
            <span class="text-base-content/60">库 schema</span><span>{{ diagnoseResult.server.library_schema_version }}</span>
            <span class="text-base-content/60">索引代次</span><span>{{ formatNumber(diagnoseResult.server.index_generation) }}</span>
            <span class="text-base-content/60">启动时间</span><span>{{ formatTime(diagnoseResult.server.started_at) }}</span>
            <span class="text-base-content/60">派生暂停</span>
            <span>
              <Badge :text="diagnoseResult.server.derived_paused ? '已暂停' : '运行中'" :tone="diagnoseResult.server.derived_paused ? 'warning' : 'success'" />
            </span>
            <span class="text-base-content/60">索引暂停</span>
            <span>
              <Badge :text="diagnoseResult.server.index_paused ? '已暂停' : '运行中'" :tone="diagnoseResult.server.index_paused ? 'warning' : 'success'" />
            </span>
            <span class="text-base-content/60">outbox pending / 最老秒</span>
            <span>{{ diagnoseResult.outbox.pending }} / {{ diagnoseResult.outbox.oldest_age_seconds }} s</span>
            <span class="text-base-content/60">search_documents_reconcile</span>
            <span>{{ diagnoseResult.reconcile.search_documents_reconcile ? "是" : "否" }}</span>
          </div>
          <div>
            <span class="text-base-content/60">已注册 runner：</span>
            <span class="font-mono">{{ diagnoseResult.registered_kinds.join("、") || "无" }}</span>
          </div>
          <div v-if="diagnoseResult.findings.length > 0">
            <div class="mb-1 font-medium">发现 findings</div>
            <div class="flex flex-wrap gap-1">
              <Badge
                v-for="finding in diagnoseResult.findings"
                :key="finding.code"
                :text="`${label(JOB_FINDING_LABELS, finding.code) || finding.code}（${finding.code}）×${finding.count}`"
                tone="warning"
              />
            </div>
          </div>
          <div v-else class="text-success">没有诊断发现。</div>
          <div v-if="diagnoseResult.queues.length > 0" class="overflow-auto">
            <table class="table table-xs">
              <thead>
                <tr><th>类型</th><th>状态</th><th>数量</th><th>最老等待秒数</th></tr>
              </thead>
              <tbody>
                <tr v-for="queue in diagnoseResult.queues" :key="`${queue.kind}:${queue.status}`">
                  <td>{{ label(JOB_KIND_LABELS, queue.kind) || queue.kind }} <span class="font-mono text-base-content/50">{{ queue.kind }}</span></td>
                  <td><Badge :text="label(JOB_STATUS_LABELS, queue.status) || queue.status" tone="info" /></td>
                  <td>{{ queue.count }}</td>
                  <td>{{ queue.oldest_age_seconds }} s</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div class="overflow-auto">
            <div class="mb-1 flex items-center gap-2">
              <span class="font-medium">任务队列</span>
              <Badge v-if="diagnoseResult.jobs_truncated" text="结果已截断（jobs_truncated）" tone="warning" />
            </div>
            <table class="table table-xs">
              <thead>
                <tr>
                  <th>任务</th><th>类型</th><th>状态</th><th>年龄</th><th>stale</th><th>尝试</th>
                  <th>待处理项</th><th>进度</th><th>错误原因</th>
                </tr>
              </thead>
              <tbody>
                <tr v-if="diagnoseResult.jobs.length === 0">
                  <td colspan="9" class="text-base-content/60">没有符合条件的任务。</td>
                </tr>
                <tr v-for="job in diagnoseResult.jobs" :key="job.job_id">
                  <td>
                    <button type="button" class="link link-hover font-mono" :title="job.job_id" @click="openJob(job.job_id)">
                      {{ job.job_id.slice(0, 8) }}…
                    </button>
                  </td>
                  <td>{{ label(JOB_KIND_LABELS, job.kind) || job.kind }}</td>
                  <td><Badge :text="label(JOB_STATUS_LABELS, job.status) || job.status" :tone="job.status === 'running' ? 'info' : job.status === 'failed' ? 'error' : 'ghost'" /></td>
                  <td>{{ job.age_seconds }} s</td>
                  <td><Badge v-if="job.stale" text="stale" tone="error" /><span v-else>—</span></td>
                  <td>{{ job.attempts }}</td>
                  <td>{{ job.pending_items }}</td>
                  <td class="tabular-nums">{{ job.progress.completed }} / {{ job.progress.total }}</td>
                  <td>{{ job.error_reason ?? "—" }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <JsonDetails :value="diagnoseResult" label="查看 JobDiagnoseResult JSON" />
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">事件同步</h2>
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
