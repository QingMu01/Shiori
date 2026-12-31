<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import EmptyState from "../ui/EmptyState.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import {
  desktopInfo,
  isDesktopAvailable,
  pickDirectory,
} from "../../core/shell/desktop.ts";
import {
  hubLibraryTitle,
  workspaceReferenceIds,
  type HubLibrary,
  type HubLibraryProbeListResult,
  type WorkspaceRecord,
} from "../../core/shell/hub.ts";
import { formatTime, shortId } from "../../core/format.ts";
import { makeError, normalizeError } from "../../core/transport.ts";
import type { ApiError, WorkspaceLibraryStatus } from "../../core/types/index.ts";
import { joinChildPath } from "../../core/workspace.ts";
import { abortBlockingLibraryWork, librarySwitchBlockReason } from "../../stores/librarySwitchGuard.ts";
import { notify, notifyError } from "../../stores/notice.ts";
import { connection } from "../../stores/connection.ts";
import {
  activeWorkspace,
  activeWorkspaceLibrary,
  createWorkspaceAction,
  deleteWorkspaceAction,
  enterWorkspace,
  leaveWorkspace,
  probeLibraryAction,
  refreshWorkspaceData,
  registerLibraryAction,
  removeLibraryAction,
  restartLibraryCoreAction,
  selectWorkspaceLibrary,
  startLibraryCoreAction,
  stopLibraryCoreAction,
  updateWorkspaceAction,
  workspace,
} from "../../stores/workspace.ts";
import { openSettings } from "../../stores/navigation.ts";

const desktopAvailable = isDesktopAvailable();
const platform = ref<string | undefined>(undefined);

const refreshBusy = ref(false);
const managerError = ref<ApiError | null>(null);
const coreBusyId = ref<string | null>(null);
const coreActionError = ref<ApiError | null>(null);
const probeResult = ref<HubLibraryProbeListResult | null>(null);
const probeError = ref<ApiError | null>(null);

const pendingSwitch = ref<{ reason: string; run: () => Promise<void> } | null>(null);
const deleteWorkspaceTarget = ref<WorkspaceRecord | null>(null);
const deleteWorkspaceBusy = ref(false);
const removeLibraryTarget = ref<HubLibrary | null>(null);
const removeLibraryBusy = ref(false);
const removeLibraryError = ref<ApiError | null>(null);
const removeLibraryReferences = ref<string[]>([]);

// --- workspace dialog -------------------------------------------------------

const wsDialog = reactive<{
  open: boolean;
  mode: "create" | "edit";
  workspaceId: string;
  id: string;
  name: string;
  libraries: string[];
  defaultLibrary: string;
  error: ApiError | null;
  formMessage: string;
  busy: boolean;
}>({
  open: false,
  mode: "create",
  workspaceId: "",
  id: "",
  name: "",
  libraries: [],
  defaultLibrary: "",
  error: null,
  formMessage: "",
  busy: false,
});

const activeLibraryId = computed(() => connection.activeLibraryId);
const hubLibraries = computed(() => workspace.libraries);
const memberRows = computed<WorkspaceLibraryStatus[]>(() => {
  const status = workspace.status;
  if (status && status.workspace_id === workspace.activeWorkspaceId) return status.libraries;
  const record = activeWorkspace.value;
  if (!record) return [];
  return record.libraries.map((member: WorkspaceRecord["libraries"][number]) => ({
    alias: member.library_alias,
    library_id: member.library_id,
    name: null,
    default: member.library_alias === record.default_library,
    online: false,
    library_path: "",
    runtime_dir: "",
    matches_registration: null,
    error_code: null,
    error: null,
    core_online: false,
    core_owned: false,
    core_active: false,
    core_pid: null,
    core_error_code: null,
  }));
});

function workspaceMemberLabel(workspace: WorkspaceRecord): string {
  return workspace.default_library;
}

function openCreateWorkspace(): void {
  wsDialog.open = true;
  wsDialog.mode = "create";
  wsDialog.workspaceId = "";
  wsDialog.id = "";
  wsDialog.name = "";
  wsDialog.libraries = [];
  wsDialog.defaultLibrary = "";
  wsDialog.error = null;
  wsDialog.formMessage = "";
}

function openEditWorkspace(record: WorkspaceRecord): void {
  wsDialog.open = true;
  wsDialog.mode = "edit";
  wsDialog.workspaceId = record.id;
  wsDialog.id = record.id;
  wsDialog.name = record.name === record.id ? "" : record.name;
  wsDialog.libraries = record.libraries.map((member) => member.library_alias);
  wsDialog.defaultLibrary = record.default_library;
  wsDialog.error = null;
  wsDialog.formMessage = "";
}

function closeWorkspaceDialog(): void {
  if (wsDialog.busy) return;
  wsDialog.open = false;
}

function toggleWorkspaceLibrary(alias: string): void {
  if (wsDialog.libraries.includes(alias)) {
    wsDialog.libraries = wsDialog.libraries.filter((item) => item !== alias);
    if (wsDialog.defaultLibrary === alias) wsDialog.defaultLibrary = wsDialog.libraries[0] ?? "";
  } else {
    wsDialog.libraries = [...wsDialog.libraries, alias];
    if (!wsDialog.defaultLibrary) wsDialog.defaultLibrary = alias;
  }
}

function validateWorkspaceForm(): string | null {
  if (wsDialog.mode === "create") {
    const id = wsDialog.id.trim();
    if (!id) return "请输入工作区 ID。";
    if (!/^[A-Za-z0-9._-]{1,64}$/.test(id)) return "工作区 ID 只能包含字母、数字、点、下划线和连字符（1–64 字符）。";
  }
  if (wsDialog.libraries.length === 0) return "请至少选择一个已注册素材库。";
  if (!wsDialog.libraries.includes(wsDialog.defaultLibrary)) return "请选择默认素材库（必须在成员列表中）。";
  return null;
}

async function submitWorkspace(): Promise<void> {
  if (wsDialog.busy) return;
  wsDialog.formMessage = validateWorkspaceForm() ?? "";
  wsDialog.error = null;
  if (wsDialog.formMessage) return;
  wsDialog.busy = true;
  try {
    if (wsDialog.mode === "create") {
      const created = await createWorkspaceAction({
        id: wsDialog.id.trim(),
        name: wsDialog.name.trim() || undefined,
        libraries: [...wsDialog.libraries],
        defaultLibrary: wsDialog.defaultLibrary,
      });
      notify({ kind: "success", title: `已创建工作区 ${created?.id ?? wsDialog.id}` });
    } else {
      const updated = await updateWorkspaceAction(wsDialog.workspaceId, {
        name: wsDialog.name.trim() || wsDialog.workspaceId,
        libraries: [...wsDialog.libraries],
        defaultLibrary: wsDialog.defaultLibrary,
      });
      notify({ kind: "success", title: `已更新工作区 ${updated?.id ?? wsDialog.workspaceId}` });
    }
    wsDialog.open = false;
  } catch (caught) {
    wsDialog.error = normalizeError(caught);
  } finally {
    wsDialog.busy = false;
  }
}

// --- guarded context switching ---------------------------------------------

function guardedSwitch(run: () => Promise<void>): void {
  const reason = librarySwitchBlockReason();
  if (reason) {
    pendingSwitch.value = { reason, run };
    return;
  }
  void run();
}

async function confirmGuardedSwitch(): Promise<void> {
  const pending = pendingSwitch.value;
  pendingSwitch.value = null;
  if (!pending) return;
  abortBlockingLibraryWork();
  await pending.run();
}

async function switchToWorkspace(record: WorkspaceRecord): Promise<void> {
  if (record.id === workspace.activeWorkspaceId && connection.server) return;
  guardedSwitch(async () => {
    managerError.value = null;
    try {
      const ok = await enterWorkspace(record.id);
      if (!ok) {
        managerError.value =
          workspace.statusError ??
          makeError("internal", "无法进入工作区，请检查工作区定义与 Hub 状态。");
        return;
      }
      if (connection.server) notify({ kind: "success", title: `已进入工作区 ${record.name || record.id}` });
    } catch (caught) {
      managerError.value = normalizeError(caught);
    }
  });
}

async function switchToMember(libraryId: string, alias: string): Promise<void> {
  if (!workspace.activeWorkspaceId) return;
  guardedSwitch(async () => {
    managerError.value = null;
    try {
      const ok = await selectWorkspaceLibrary(libraryId);
      if (!ok) {
        managerError.value =
          workspace.statusError ??
          makeError("internal", `无法启动素材库 ${alias} 的 Core。`);
      }
    } catch (caught) {
      managerError.value = normalizeError(caught);
    }
  });
}

async function deleteWorkspaceConfirmed(): Promise<void> {
  const target = deleteWorkspaceTarget.value;
  deleteWorkspaceTarget.value = null;
  if (!target || deleteWorkspaceBusy.value) return;
  deleteWorkspaceBusy.value = true;
  managerError.value = null;
  try {
    await deleteWorkspaceAction(target.id);
    notify({ kind: "success", title: `已删除工作区 ${target.id}（相关 HTTP MCP 服务已停止）` });
  } catch (caught) {
    managerError.value = normalizeError(caught);
    notifyError("删除工作区失败", caught);
  } finally {
    deleteWorkspaceBusy.value = false;
  }
}

// --- hub library registration ------------------------------------------------

const regDialog = reactive<{
  open: boolean;
  mode: "existing" | "create";
  alias: string;
  name: string;
  weight: string;
  pickedLibrary: string;
  pickedParent: string;
  folderName: string;
  error: ApiError | null;
  formMessage: string;
  busy: boolean;
}>({
  open: false,
  mode: "existing",
  alias: "",
  name: "",
  weight: "",
  pickedLibrary: "",
  pickedParent: "",
  folderName: "",
  error: null,
  formMessage: "",
  busy: false,
});

const registerTargetPath = computed(() =>
  regDialog.mode === "existing"
    ? regDialog.pickedLibrary.trim()
    : joinChildPath(regDialog.pickedParent, regDialog.folderName, platform.value),
);

function openRegisterDialog(mode: "existing" | "create"): void {
  regDialog.open = true;
  regDialog.mode = mode;
  regDialog.alias = "";
  regDialog.name = "";
  regDialog.weight = "";
  regDialog.pickedLibrary = "";
  regDialog.pickedParent = "";
  regDialog.folderName = "";
  regDialog.error = null;
  regDialog.formMessage = "";
}

function closeRegisterDialog(): void {
  if (regDialog.busy) return;
  regDialog.open = false;
}

async function pickRegisterPath(): Promise<void> {
  if (!desktopAvailable) {
    regDialog.error = makeError("internal", "当前环境不能选择本地文件夹；请使用桌面应用。", {
      reason: "desktop_unavailable",
    });
    return;
  }
  regDialog.error = null;
  try {
    const picked =
      regDialog.mode === "existing"
        ? await pickDirectory({ title: "选择已有素材库文件夹" })
        : await pickDirectory({ title: "选择新素材库所在父文件夹" });
    if (!picked) return;
    if (regDialog.mode === "existing") regDialog.pickedLibrary = picked;
    else regDialog.pickedParent = picked;
  } catch (caught) {
    regDialog.error = normalizeError(caught);
  }
}

function validateRegisterForm(): string | null {
  const alias = regDialog.alias.trim();
  if (!alias) return "请填写素材库别名（alias）。";
  if (!/^[A-Za-z0-9._-]{1,64}$/.test(alias)) return "别名只能包含字母、数字、点、下划线和连字符（1–64 字符）。";
  if (regDialog.mode === "create") {
    const folder = regDialog.folderName.trim();
    if (!folder) return "请填写新素材库文件夹名称。";
    if (/[\\/]/.test(folder) || folder === "." || folder === "..") {
      return "文件夹名称不能包含 / 或 \\，也不能是 . 或 ..。";
    }
  }
  if (!registerTargetPath.value) return "请先通过文件夹选择器选择路径。";
  if (regDialog.weight.trim()) {
    const weight = Number(regDialog.weight);
    if (!Number.isFinite(weight) || weight <= 0) return "权重必须是大于 0 的数字。";
  }
  return null;
}

async function submitRegister(): Promise<void> {
  if (regDialog.busy) return;
  regDialog.formMessage = validateRegisterForm() ?? "";
  regDialog.error = null;
  if (regDialog.formMessage) return;
  regDialog.busy = true;
  try {
    const weight = regDialog.weight.trim() ? Number(regDialog.weight) : undefined;
    await registerLibraryAction({
      alias: regDialog.alias.trim(),
      libraryDir: registerTargetPath.value,
      name: regDialog.name.trim() || undefined,
      weight,
      create: regDialog.mode === "create",
    });
    notify({
      kind: "success",
      title: regDialog.mode === "create" ? "已创建并注册素材库" : "已注册现有素材库",
    });
    regDialog.open = false;
  } catch (caught) {
    regDialog.error = normalizeError(caught);
  } finally {
    regDialog.busy = false;
  }
}

async function runProbe(): Promise<void> {
  probeError.value = null;
  probeResult.value = null;
  try {
    probeResult.value = await probeLibraryAction();
    notify({ kind: "success", title: "已完成 Hub 库探测" });
  } catch (caught) {
    probeError.value = normalizeError(caught);
  }
}

async function removeLibraryConfirmed(): Promise<void> {
  const target = removeLibraryTarget.value;
  removeLibraryTarget.value = null;
  if (!target || removeLibraryBusy.value) return;
  removeLibraryBusy.value = true;
  removeLibraryError.value = null;
  removeLibraryReferences.value = [];
  try {
    await removeLibraryAction(target.alias);
    notify({ kind: "success", title: `已移除 Hub 素材库 ${target.alias}` });
  } catch (caught) {
    const error = normalizeError(caught);
    removeLibraryError.value = error;
    removeLibraryReferences.value = workspaceReferenceIds(error);
    notifyError("移除素材库失败", caught);
  } finally {
    removeLibraryBusy.value = false;
  }
}

// --- per-library Core controls ---------------------------------------------

async function runCoreAction(kind: "start" | "stop" | "restart", libraryId: string): Promise<void> {
  if (coreBusyId.value) return;
  coreBusyId.value = libraryId;
  coreActionError.value = null;
  try {
    if (kind === "start") await startLibraryCoreAction(libraryId);
    else if (kind === "stop") await stopLibraryCoreAction(libraryId);
    else await restartLibraryCoreAction(libraryId);
    notify({
      kind: "success",
      title: kind === "start" ? "Core 已启动" : kind === "stop" ? "Core 已停止" : "Core 已重启",
    });
  } catch (caught) {
    coreActionError.value = normalizeError(caught);
    notifyError("Core 操作失败", caught);
  } finally {
    coreBusyId.value = null;
  }
}

async function refreshAll(): Promise<void> {
  refreshBusy.value = true;
  managerError.value = null;
  try {
    await refreshWorkspaceData(workspace.activeWorkspaceId);
  } finally {
    refreshBusy.value = false;
  }
}

function leaveToSingleLibraryMode(): void {
  leaveWorkspace();
  notify({ kind: "info", title: "已退出工作区上下文；可在欢迎页打开单库" });
  openSettings("workspace");
}

onMounted(() => {
  void refreshWorkspaceData(workspace.activeWorkspaceId);
  if (isDesktopAvailable()) {
    void desktopInfo()
      .then((info) => {
        platform.value = info.platform;
      })
      .catch(() => undefined);
  }
});
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <div class="flex flex-wrap items-start justify-between gap-2">
      <div class="min-w-0">
        <h2 class="text-base font-semibold">工作区与多库管理（应用级）</h2>
        <p class="text-xs text-base-content/60">
          工作区是 Hub 控制层的已注册库集合与默认库（本地导航范围，不是安全 ACL）；各库内容、权限、任务与审计仍由各自 Core 管理。切换活动库不会停止其他 Core 或 MCP 服务。
        </p>
        <div v-if="workspace.hubDir" class="mt-1 text-xs text-base-content/60">
          Hub 状态目录：<code class="font-mono">{{ workspace.hubDir }}</code>
        </div>
      </div>
      <button type="button" class="btn btn-outline btn-sm" :disabled="refreshBusy" @click="refreshAll">
        <span v-if="refreshBusy" class="loading loading-spinner loading-xs"></span>
        {{ refreshBusy ? "刷新中…" : "刷新全部" }}
      </button>
    </div>

    <div v-if="!desktopAvailable" class="alert alert-info alert-soft text-xs">
      <span>当前环境不能访问本地 Hub 与多 Core 监督；工作区/Hub 管理需在桌面应用中使用。</span>
    </div>

    <ErrorNotice v-if="workspace.error" :error="workspace.error" title="工作区或 Hub 操作失败" />
    <ErrorNotice v-if="managerError" :error="managerError" title="操作失败" />
    <ErrorNotice v-if="workspace.statusError" :error="workspace.statusError" title="读取工作区状态失败" />
    <ErrorNotice v-if="coreActionError" :error="coreActionError" title="Core 操作失败" />

    <!-- Active workspace status + cores -->
    <section v-if="activeWorkspace" class="card min-w-0 bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="min-w-0">
            <h3 class="text-sm font-semibold">
              当前工作区：{{ activeWorkspace.name || activeWorkspace.id }}
              <span class="ml-1 font-mono text-xs text-base-content/50">{{ activeWorkspace.id }}</span>
            </h3>
            <div class="text-xs text-base-content/60">
              默认库：<span class="font-mono">{{ activeWorkspace.default_library }}</span>
              · 租户 <span class="font-mono">{{ activeWorkspace.tenant_id }}</span>
              · 当前活动库：
              <span class="font-medium text-base-content">
                {{ activeWorkspaceLibrary ? hubLibraryTitle({ alias: activeWorkspaceLibrary.alias, name: activeWorkspaceLibrary.name }) : "—" }}
              </span>
            </div>
          </div>
          <div class="flex flex-wrap gap-1">
            <button type="button" class="btn btn-ghost btn-xs" :disabled="refreshBusy" @click="refreshAll">
              刷新状态
            </button>
            <button type="button" class="btn btn-ghost btn-xs" @click="leaveToSingleLibraryMode">
              退出工作区上下文
            </button>
          </div>
        </div>

        <div class="overflow-x-auto rounded-box border border-base-300">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>别名 / 名称</th>
                <th>成员状态</th>
                <th>Core 状态</th>
                <th>库 ID</th>
                <th>Schema</th>
                <th>路径 / 运行时</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="memberRows.length === 0">
                <td colspan="7" class="text-center text-base-content/60">工作区没有成员库。</td>
              </tr>
              <tr
                v-for="member in memberRows"
                :key="member.library_id"
                :class="{ 'bg-primary/5': member.library_id === activeLibraryId }"
              >
                <td class="min-w-36">
                  <div class="flex flex-wrap items-center gap-1">
                    <span class="font-medium">{{ member.name || member.alias }}</span>
                    <span class="font-mono text-xs text-base-content/60">{{ member.alias }}</span>
                    <Badge v-if="member.default" text="默认" tone="info" />
                    <Badge
                      v-if="member.library_id === activeLibraryId"
                      text="当前活动"
                      tone="primary"
                    />
                  </div>
                  <div v-if="member.error" class="mt-1 max-w-72 text-xs text-error">
                    {{ member.error_code ? `[${member.error_code}] ` : "" }}{{ member.error }}
                  </div>
                </td>
                <td>
                  <Badge
                    :text="member.online ? '在线' : '离线'"
                    :tone="member.online ? 'success' : 'error'"
                  />
                  <div
                    v-if="member.matches_registration === false"
                    class="mt-1 text-xs text-error"
                  >
                    库身份不匹配
                  </div>
                </td>
                <td>
                  <Badge
                    :text="member.core_online ? 'Core 在线' : 'Core 离线'"
                    :tone="member.core_online ? 'success' : 'warning'"
                  />
                  <div class="mt-1 flex flex-wrap gap-1">
                    <Badge v-if="member.core_active" text="活动目标" tone="ghost" />
                    <Badge v-if="member.core_owned" text="桌面启动" tone="ghost" />
                  </div>
                  <div v-if="member.core_pid" class="mt-1 text-[11px] text-base-content/60">
                    PID {{ member.core_pid }}
                  </div>
                  <div v-if="member.core_error_code" class="mt-1 text-[11px] text-error">
                    {{ member.core_error_code }}
                  </div>
                </td>
                <td class="font-mono text-xs" :title="member.library_id">{{ shortId(member.library_id) }}</td>
                <td>{{ member.schema_version ? `v${member.schema_version}` : "—" }}</td>
                <td class="max-w-64">
                  <div class="truncate font-mono text-[11px]" :title="member.library_path">
                    {{ member.library_path || "—" }}
                  </div>
                  <div class="truncate font-mono text-[11px] text-base-content/60" :title="member.runtime_dir">
                    {{ member.runtime_dir || "—" }}
                  </div>
                </td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <button
                      v-if="member.library_id !== activeLibraryId || !connection.server"
                      type="button"
                      class="btn btn-primary btn-xs"
                      :disabled="coreBusyId === member.library_id || !desktopAvailable"
                      @click="switchToMember(member.library_id, member.alias)"
                    >
                      {{ member.library_id === activeLibraryId ? "启动 Core" : "设为活动库" }}
                    </button>
                    <button
                      v-if="!member.core_online"
                      type="button"
                      class="btn btn-outline btn-xs"
                      :disabled="coreBusyId === member.library_id || !desktopAvailable"
                      @click="runCoreAction('start', member.library_id)"
                    >
                      启动
                    </button>
                    <button
                      v-if="member.core_online"
                      type="button"
                      class="btn btn-outline btn-error btn-xs"
                      :disabled="coreBusyId === member.library_id || !desktopAvailable"
                      @click="runCoreAction('stop', member.library_id)"
                    >
                      停止
                    </button>
                    <button
                      type="button"
                      class="btn btn-outline btn-xs"
                      :disabled="coreBusyId === member.library_id || !desktopAvailable"
                      @click="runCoreAction('restart', member.library_id)"
                    >
                      重启
                    </button>
                  </div>
                  <div v-if="coreBusyId === member.library_id" class="mt-1 text-[11px] text-base-content/60">
                    正在操作…
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <!-- Workspaces -->
    <section class="card min-w-0 bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 class="text-sm font-semibold">工作区</h3>
          <button type="button" class="btn btn-primary btn-sm" :disabled="!desktopAvailable" @click="openCreateWorkspace">
            新建工作区
          </button>
        </div>
        <EmptyState
          v-if="workspace.workspaces.length === 0 && !workspace.loading"
          title="还没有工作区"
          description="先在上方/下方注册至少一个素材库，再创建包含成员库与默认库的工作区。未创建工作区时仍可使用单库兼容模式。"
          action-label="注册现有素材库"
          @action="openRegisterDialog('existing')"
        />
        <div v-else class="grid gap-2">
          <article
            v-for="record in workspace.workspaces"
            :key="record.id"
            class="rounded-box border border-base-300 p-3"
            :class="{ 'border-primary/50 bg-primary/5': record.id === workspace.activeWorkspaceId }"
          >
            <div class="flex flex-wrap items-start justify-between gap-2">
              <div class="min-w-0">
                <div class="flex flex-wrap items-center gap-1.5">
                  <span class="font-medium">{{ record.name || record.id }}</span>
                  <span class="font-mono text-xs text-base-content/60">{{ record.id }}</span>
                  <Badge v-if="record.id === workspace.activeWorkspaceId" text="当前工作区" tone="primary" />
                  <Badge :text="`默认库 ${workspaceMemberLabel(record)}`" tone="ghost" />
                </div>
                <div class="mt-1 flex flex-wrap gap-1">
                  <span
                    v-for="member in record.libraries"
                    :key="`${member.library_alias}:${member.library_id}`"
                    class="badge badge-outline badge-sm font-mono"
                    :title="`${member.library_alias} · ${member.library_id}`"
                  >
                    {{ member.library_alias }}
                    <span v-if="member.library_alias === record.default_library" class="ml-0.5 text-primary">★</span>
                  </span>
                </div>
                <div class="mt-1 text-[11px] text-base-content/50">
                  租户 {{ record.tenant_id }} · 更新于 {{ formatTime(record.updated_at) }}
                </div>
              </div>
              <div class="flex flex-wrap gap-1">
                <button
                  type="button"
                  class="btn btn-primary btn-xs"
                  :disabled="!desktopAvailable || (record.id === workspace.activeWorkspaceId && connection.server !== null)"
                  @click="switchToWorkspace(record)"
                >
                  {{ record.id === workspace.activeWorkspaceId ? (connection.server ? "当前" : "重新连接") : "进入" }}
                </button>
                <button type="button" class="btn btn-outline btn-xs" :disabled="!desktopAvailable" @click="openEditWorkspace(record)">
                  编辑
                </button>
                <button
                  type="button"
                  class="btn btn-outline btn-error btn-xs"
                  :disabled="!desktopAvailable"
                  @click="deleteWorkspaceTarget = record"
                >
                  删除
                </button>
              </div>
            </div>
          </article>
        </div>
      </div>
    </section>

    <!-- Hub libraries -->
    <section class="card min-w-0 bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 class="text-sm font-semibold">Hub 已注册素材库</h3>
            <p class="text-xs text-base-content/60">
              通过原生文件夹选择器注册已有素材库或创建新库；每个库使用独立运行时目录与 Core（由桌面监督）。
            </p>
          </div>
          <div class="flex flex-wrap gap-1">
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="!desktopAvailable"
              @click="openRegisterDialog('existing')"
            >
              注册现有库…
            </button>
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="!desktopAvailable"
              @click="openRegisterDialog('create')"
            >
              创建新库…
            </button>
            <button type="button" class="btn btn-ghost btn-sm" :disabled="!desktopAvailable" @click="runProbe">
              探测全部
            </button>
          </div>
        </div>

        <ErrorNotice v-if="probeError" :error="probeError" title="探测素材库失败" />
        <div v-if="probeResult" class="rounded-box border border-base-300 bg-base-200/40 p-2 text-xs">
          <div class="mb-1 font-medium">探测结果（{{ probeResult.libraries.length }} 个库）</div>
          <ul class="flex flex-col gap-0.5">
            <li v-for="item in probeResult.libraries" :key="item.alias">
              <span class="font-mono">{{ item.alias }}</span>：
              <span :class="item.online ? 'text-success' : 'text-error'">{{ item.online ? "在线" : "离线" }}</span>
              <span v-if="item.matches_registration === false" class="ml-1 text-error">身份不匹配</span>
              <span v-if="item.error" class="ml-1 text-base-content/60">{{ item.error }}</span>
            </li>
          </ul>
        </div>

        <ErrorNotice v-if="removeLibraryError" :error="removeLibraryError" title="移除素材库失败" />
        <div
          v-if="removeLibraryReferences.length > 0"
          class="rounded-box border border-warning/50 bg-warning/10 px-3 py-2 text-xs"
        >
          该素材库仍被工作区引用：<span class="font-mono">{{ removeLibraryReferences.join("、") }}</span>。
          请先在「工作区」中编辑这些工作区并移除成员，再删除素材库注册。
        </div>

        <EmptyState
          v-if="hubLibraries.length === 0 && !workspace.loading"
          title="还没有注册素材库"
          description="点击「注册现有库」选择已有素材库文件夹，或「创建新库」在已选父文件夹下创建新素材库。"
        />
        <div v-else class="min-w-0 overflow-x-auto rounded-box border border-base-300">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>别名 / 名称</th>
                <th>状态</th>
                <th>Core</th>
                <th>库 ID / Schema</th>
                <th>路径 / 运行时</th>
                <th>权重</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="library in hubLibraries" :key="library.alias">
                <td class="min-w-36">
                  <div class="font-medium">{{ hubLibraryTitle(library) }}</div>
                  <div v-if="library.matches_registration === false" class="mt-0.5 text-xs text-error">
                    库身份不匹配
                  </div>
                  <div v-if="library.error" class="mt-0.5 max-w-64 text-xs text-base-content/60">
                    {{ library.error_code ? `[${library.error_code}] ` : "" }}{{ library.error }}
                  </div>
                </td>
                <td>
                  <Badge :text="library.online ? '在线' : '离线'" :tone="library.online ? 'success' : 'error'" />
                </td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <Badge v-if="library.active" text="活动" tone="primary" />
                    <Badge v-if="library.owned" text="桌面启动" tone="ghost" />
                  </div>
                  <div class="mt-0.5 text-[11px] text-base-content/60">
                    {{ library.pid ? `PID ${library.pid}` : "—" }}
                  </div>
                </td>
                <td class="font-mono text-xs">
                  <div :title="library.library_id">{{ shortId(library.library_id) }}</div>
                  <div class="text-base-content/60">{{ library.schema_version ? `v${library.schema_version}` : "—" }}</div>
                </td>
                <td class="max-w-64">
                  <div class="truncate font-mono text-[11px]" :title="library.library_dir">{{ library.library_dir }}</div>
                  <div class="truncate font-mono text-[11px] text-base-content/60" :title="library.runtime_dir">
                    {{ library.runtime_dir }}
                  </div>
                </td>
                <td>{{ library.weight }}</td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <button
                      v-if="!library.online"
                      type="button"
                      class="btn btn-primary btn-xs"
                      :disabled="coreBusyId === library.library_id || !desktopAvailable"
                      @click="runCoreAction('start', library.library_id)"
                    >
                      启动
                    </button>
                    <button
                      v-if="library.online"
                      type="button"
                      class="btn btn-outline btn-error btn-xs"
                      :disabled="coreBusyId === library.library_id || !desktopAvailable"
                      @click="runCoreAction('stop', library.library_id)"
                    >
                      停止
                    </button>
                    <button
                      type="button"
                      class="btn btn-outline btn-xs"
                      :disabled="coreBusyId === library.library_id || !desktopAvailable"
                      @click="runCoreAction('restart', library.library_id)"
                    >
                      重启
                    </button>
                    <button
                      type="button"
                      class="btn btn-outline btn-error btn-xs"
                      :disabled="removeLibraryBusy || !desktopAvailable"
                      @click="removeLibraryTarget = library"
                    >
                      移除
                    </button>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <!-- Workspace create/edit dialog -->
    <dialog class="modal" :class="{ 'modal-open': wsDialog.open }">
      <div class="modal-box max-w-xl">
        <h3 class="text-lg font-semibold">{{ wsDialog.mode === "create" ? "新建工作区" : "编辑工作区" }}</h3>
        <p class="mt-1 text-xs text-base-content/60">
          选择已注册素材库作为成员并指定默认库；工作区只是控制层导航范围，不改变各库权限与内容。
        </p>
        <form class="mt-4 flex flex-col gap-3" @submit.prevent="submitWorkspace">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">工作区 ID（1–64 位字母、数字、._-）</span>
            <input
              v-model="wsDialog.id"
              class="input input-sm w-full font-mono"
              :disabled="wsDialog.mode === 'edit' || wsDialog.busy"
              placeholder="例如 ws-main"
            />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示名称（可选）</span>
            <input v-model="wsDialog.name" class="input input-sm w-full" :disabled="wsDialog.busy" placeholder="例如 主力素材工作区" />
          </label>
          <div>
            <div class="mb-1 text-xs text-base-content/60">成员素材库（至少一个）</div>
            <div v-if="hubLibraries.length === 0" class="text-xs text-warning">
              还没有已注册素材库；请先关闭对话框并注册素材库。
            </div>
            <div v-else class="flex max-h-48 flex-col gap-1 overflow-auto rounded-box border border-base-300 p-2">
              <label
                v-for="library in hubLibraries"
                :key="library.alias"
                class="flex cursor-pointer items-center gap-2 rounded px-1 py-0.5 text-sm hover:bg-base-200"
              >
                <input
                  type="checkbox"
                  class="checkbox checkbox-xs"
                  :checked="wsDialog.libraries.includes(library.alias)"
                  :disabled="wsDialog.busy"
                  @change="toggleWorkspaceLibrary(library.alias)"
                />
                <span class="font-medium">{{ hubLibraryTitle(library) }}</span>
                <span class="font-mono text-[11px] text-base-content/50" :title="library.library_id">
                  {{ shortId(library.library_id) }}
                </span>
                <Badge v-if="!library.online" text="离线" tone="warning" />
              </label>
            </div>
          </div>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">默认素材库</span>
            <select v-model="wsDialog.defaultLibrary" class="select select-sm w-full" :disabled="wsDialog.busy">
              <option value="">（请先选择成员库）</option>
              <option v-for="alias in wsDialog.libraries" :key="alias" :value="alias">{{ alias }}</option>
            </select>
          </label>
          <div v-if="wsDialog.formMessage" class="text-xs text-error">{{ wsDialog.formMessage }}</div>
          <ErrorNotice v-if="wsDialog.error" :error="wsDialog.error" title="保存工作区失败" />
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="wsDialog.busy" @click="closeWorkspaceDialog">取消</button>
            <button type="submit" class="btn btn-primary btn-sm" :disabled="wsDialog.busy">
              <span v-if="wsDialog.busy" class="loading loading-spinner loading-xs"></span>
              {{ wsDialog.mode === "create" ? "创建工作区" : "保存修改" }}
            </button>
          </div>
        </form>
      </div>
      <div class="modal-backdrop" @click="!wsDialog.busy && closeWorkspaceDialog()"></div>
    </dialog>

    <!-- Hub library register/create dialog -->
    <dialog class="modal" :class="{ 'modal-open': regDialog.open }">
      <div class="modal-box max-w-xl">
        <h3 class="text-lg font-semibold">
          {{ regDialog.mode === "create" ? "创建并注册新素材库" : "注册现有素材库" }}
        </h3>
        <p class="mt-1 text-xs text-base-content/60">
          路径只能通过系统文件夹选择器获取；桌面会为该库分配独立运行时目录并通过 Core 校验库身份。
        </p>
        <form class="mt-4 flex flex-col gap-3" @submit.prevent="submitRegister">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">别名（alias，工作区引用与跨库检索使用）</span>
            <input
              v-model="regDialog.alias"
              class="input input-sm w-full font-mono"
              :disabled="regDialog.busy"
              placeholder="例如 main"
            />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示名称（可选）</span>
            <input v-model="regDialog.name" class="input input-sm w-full" :disabled="regDialog.busy" />
          </label>
          <div class="form-control">
            <span class="mb-1 text-xs text-base-content/60">
              {{ regDialog.mode === "create" ? "父文件夹（通过选择器）" : "素材库文件夹（通过选择器）" }}
            </span>
            <div class="flex flex-wrap items-center gap-2">
              <input
                :value="regDialog.mode === 'existing' ? regDialog.pickedLibrary : regDialog.pickedParent"
                readonly
                class="input input-sm min-w-48 flex-1 font-mono"
                :placeholder="regDialog.mode === 'existing' ? '尚未选择素材库文件夹' : '尚未选择父文件夹'"
              />
              <button type="button" class="btn btn-outline btn-sm" :disabled="regDialog.busy" @click="pickRegisterPath">
                选择文件夹…
              </button>
            </div>
          </div>
          <label v-if="regDialog.mode === 'create'" class="form-control">
            <span class="mb-1 text-xs text-base-content/60">新素材库文件夹名称（不能包含 / 或 \）</span>
            <input
              v-model="regDialog.folderName"
              class="input input-sm w-full font-mono"
              :disabled="regDialog.busy"
              placeholder="例如 Assets"
            />
          </label>
          <div class="rounded-box border border-base-300 bg-base-200/60 p-2.5 text-xs">
            <div class="text-base-content/60">目标路径：</div>
            <div class="mt-0.5 font-mono break-all">{{ registerTargetPath || "（请先通过选择器选择路径）" }}</div>
            <div v-if="regDialog.mode === 'create'" class="mt-1 text-base-content/60">
              将创建新素材库（create=true），并自动启动独立 Core 校验。
            </div>
          </div>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">权重（可选，默认 1）</span>
            <input
              v-model="regDialog.weight"
              class="input input-sm w-32"
              inputmode="decimal"
              :disabled="regDialog.busy"
            />
          </label>
          <div v-if="regDialog.formMessage" class="text-xs text-error">{{ regDialog.formMessage }}</div>
          <ErrorNotice v-if="regDialog.error" :error="regDialog.error" title="注册素材库失败" />
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="regDialog.busy" @click="closeRegisterDialog">取消</button>
            <button type="submit" class="btn btn-primary btn-sm" :disabled="regDialog.busy || !desktopAvailable">
              <span v-if="regDialog.busy" class="loading loading-spinner loading-xs"></span>
              {{ regDialog.mode === "create" ? "创建并注册" : "注册" }}
            </button>
          </div>
        </form>
      </div>
      <div class="modal-backdrop" @click="!regDialog.busy && closeRegisterDialog()"></div>
    </dialog>

    <ConfirmDialog
      :open="pendingSwitch !== null"
      title="切换素材库会中断当前导入"
      :message="
        pendingSwitch
          ? `${pendingSwitch.reason} 确认中止当前导入并切换吗？已上传的草稿将被取消。`
          : ''
      "
      confirm-label="中止导入并切换"
      danger
      @confirm="confirmGuardedSwitch"
      @cancel="pendingSwitch = null"
    />

    <ConfirmDialog
      :open="deleteWorkspaceTarget !== null"
      title="删除工作区"
      message="删除工作区只会移除 Hub 中的工作区定义并停止该工作区托管的 HTTP MCP 服务，不会删除素材库、Core 或权威内容；引用该工作区的 AI 配置需更新。确定删除吗？"
      confirm-label="删除工作区"
      danger
      :busy="deleteWorkspaceBusy"
      @confirm="deleteWorkspaceConfirmed"
      @cancel="deleteWorkspaceTarget = null"
    />

    <ConfirmDialog
      :open="removeLibraryTarget !== null"
      title="移除 Hub 素材库注册"
      :message="
        removeLibraryTarget
          ? `确定从 Hub 移除素材库注册「${removeLibraryTarget.alias}」吗？不会删除库目录、权威数据或正在运行的 Core；被工作区引用时会被 Hub 拒绝。`
          : ''
      "
      confirm-label="移除注册"
      danger
      :busy="removeLibraryBusy"
      @confirm="removeLibraryConfirmed"
      @cancel="removeLibraryTarget = null"
    />
  </div>
</template>
