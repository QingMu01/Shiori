<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch, type Component } from "vue";

import Badge from "./components/ui/Badge.vue";
import ConfirmDialog from "./components/ui/ConfirmDialog.vue";
import ErrorNotice from "./components/ui/ErrorNotice.vue";
import ToastStack from "./components/ui/ToastStack.vue";
import WelcomeView from "./views/WelcomeView.vue";
import LibraryView from "./views/LibraryView.vue";
import ImportView from "./views/ImportView.vue";
import AgentsView from "./views/AgentsView.vue";
import InboxView from "./views/InboxView.vue";
import SettingsView from "./views/SettingsView.vue";
import WorkspaceSearchDialog from "./components/workspace/WorkspaceSearchDialog.vue";
import { hubLibraryTitle } from "./core/shell/hub.ts";
import { isDesktopAvailable, pickDirectory } from "./core/shell/desktop.ts";
import { makeError, normalizeError } from "./core/transport.ts";
import type { ApiError } from "./core/types/index.ts";
import { viewContextKey } from "./core/workspace.ts";
import { attention, refreshAttention } from "./stores/attention.ts";
import {
  boot,
  clearContext,
  connectRunning,
  connection,
  disconnect,
  libraryDisplayName,
  libraryPath,
  switchLibrary,
  workspaceLibraryOffline,
} from "./stores/connection.ts";
import { events } from "./stores/events.ts";
import {
  clearImportDrop,
  importDrop,
  queueImportDropPaths,
  setImportDragging,
} from "./stores/importDrop.ts";
import {
  abortBlockingLibraryWork,
  librarySwitchBlockReason,
} from "./stores/librarySwitchGuard.ts";
import {
  VIEWS,
  clearAssetHandoff,
  clearJobHandoff,
  navigation,
  openImport,
  openInbox,
  openSettings,
  type ViewId,
} from "./stores/navigation.ts";
import { notify, notifyError } from "./stores/notice.ts";
import { preferences } from "./stores/preferences.ts";
import {
  activateRuntimeForLibrary,
  activeWorkspace,
  activeWorkspaceLibrary,
  deactivateRuntimeStores,
  enterWorkspace,
  leaveWorkspace,
  refreshWorkspaces,
  restartLibraryCoreAction,
  selectWorkspaceLibrary,
  startLibraryCoreAction,
  stopLibraryCoreAction,
  workspace,
  workspaceMembers,
} from "./stores/workspace.ts";

const VIEW_COMPONENTS: Record<ViewId, Component> = {
  library: LibraryView,
  import: ImportView,
  agents: AgentsView,
  inbox: InboxView,
  settings: SettingsView,
};

const currentView = computed(() => VIEW_COMPONENTS[navigation.active]);
const activeDefinition = computed(() => VIEWS.find((view) => view.id === navigation.active));

const STATUS = {
  connected: { text: "已连接", tone: "success" as const },
  connecting: { text: "连接中", tone: "ghost" as const },
  degraded: { text: "连接已中断", tone: "error" as const },
  idle: { text: "未连接", tone: "neutral" as const },
};
const status = computed(() => STATUS[connection.status]);
const hasContext = computed(() => connection.server !== null || connection.workspaceId !== null);
const workspaceConnecting = computed(
  () => workspace.activeWorkspaceId !== null && connection.status === "connecting",
);
const showBootLoader = computed(
  () => !hasContext.value && (connection.bootState === "idle" || connection.bootState === "booting"),
);
const viewKey = computed(
  () =>
    `${viewContextKey(
      workspace.activeWorkspaceId ?? connection.workspaceId,
      connection.activeLibraryId,
    )}:${navigation.active}`,
);
const sidebarViews = VIEWS;
const contentRef = ref<HTMLElement | null>(null);
let unlistenDragDrop: (() => void) | null = null;
let dragDropGeneration = 0;

const workspaceSwitching = ref(false);
const coreBusy = ref(false);
const switchError = ref<ApiError | null>(null);
const workspaceActionError = ref<ApiError | null>(null);
const searchOpen = ref(false);
const pendingSwitch = ref<{ reason: string; run: () => Promise<void> } | null>(null);

const workspaceName = computed(() => {
  const record = activeWorkspace.value;
  if (!record) return "";
  return record.name && record.name !== record.id ? record.name : record.id;
});
const activeLibrarySelectValue = computed(
  () => activeWorkspaceLibrary.value?.library_id ?? connection.activeLibraryId ?? "",
);
const headerWorkspaceError = computed<ApiError | null>(
  () => workspaceActionError.value ?? workspace.statusError,
);
const coreBadge = computed(() => {
  if (!workspace.activeWorkspaceId) return null;
  if (connection.server) {
    return { text: "Core 在线", tone: "success" as const };
  }
  return { text: "Core 离线", tone: "warning" as const };
});

function canAcceptDroppedFiles(): boolean {
  return connection.server !== null && connection.status === "connected";
}

async function registerDragDrop(): Promise<void> {
  if (!isDesktopAvailable()) return;
  const generation = ++dragDropGeneration;
  try {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    const off = await getCurrentWebview().onDragDropEvent((event) => {
      if (generation !== dragDropGeneration) return;
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        setImportDragging(canAcceptDroppedFiles());
        return;
      }
      if (payload.type === "drop") {
        setImportDragging(false);
        if (!canAcceptDroppedFiles()) return;
        if (queueImportDropPaths(payload.paths) > 0) openImport();
        return;
      }
      setImportDragging(false);
    });
    if (generation !== dragDropGeneration) {
      off();
      return;
    }
    unlistenDragDrop = off;
  } catch {
    // Native drag-drop is optional; the picker buttons remain available.
  }
}

function unregisterDragDrop(): void {
  dragDropGeneration += 1;
  if (unlistenDragDrop) {
    unlistenDragDrop();
    unlistenDragDrop = null;
  }
  setImportDragging(false);
}

onMounted(() => {
  void boot();
  void registerDragDrop();
  if (isDesktopAvailable() && !workspace.loaded) void refreshWorkspaces();
});

watch(
  () => navigation.active,
  () => {
    void nextTick(() => {
      if (contentRef.value) contentRef.value.scrollTop = 0;
    });
  },
);

watch(
  () => [connection.status, connection.epoch] as const,
  ([value, epoch]) => {
    if (value !== "connected") {
      setImportDragging(false);
      deactivateRuntimeStores();
      if (!connection.server && !connection.workspaceId) clearImportDrop();
      return;
    }
    const libraryId = connection.activeLibraryId ?? connection.server?.server.library_id ?? null;
    if (epoch !== connection.epoch || connection.status !== "connected") return;
    const fromSeq = connection.server?.server.event_seq;
    activateRuntimeForLibrary(libraryId, fromSeq);
  },
);

watch(
  () => `${events.approvals}:${events.jobs}`,
  () => {
    if (connection.status === "connected") void refreshAttention();
  },
);

onBeforeUnmount(() => {
  unregisterDragDrop();
  deactivateRuntimeStores();
});

async function reconnect(): Promise<void> {
  if (workspace.activeWorkspaceId && connection.activeLibraryId) {
    await startActiveCore();
    return;
  }
  await connectRunning(connection.runtimeDir);
}

// --- workspace / library context switching ----------------------------------

function guardedSwitch(run: () => Promise<void>): void {
  const reason = librarySwitchBlockReason();
  if (reason) {
    pendingSwitch.value = { reason, run };
    return;
  }
  void run();
}

async function confirmPendingSwitch(): Promise<void> {
  const pending = pendingSwitch.value;
  pendingSwitch.value = null;
  if (!pending) return;
  abortBlockingLibraryWork();
  await pending.run();
}

async function startActiveCore(): Promise<void> {
  const libraryId = connection.activeLibraryId;
  if (!libraryId || coreBusy.value) return;
  coreBusy.value = true;
  workspaceActionError.value = null;
  try {
    await startLibraryCoreAction(libraryId);
    if (connection.status === "connected") {
      notify({ kind: "success", title: "素材库 Core 已启动并连接" });
    }
  } catch (caught) {
    workspaceActionError.value = normalizeError(caught);
    notifyError("启动 Core 失败", caught);
  } finally {
    coreBusy.value = false;
  }
}

async function restartActiveCore(): Promise<void> {
  const libraryId = connection.activeLibraryId;
  if (!libraryId || coreBusy.value) return;
  coreBusy.value = true;
  workspaceActionError.value = null;
  try {
    await restartLibraryCoreAction(libraryId);
    notify({ kind: "success", title: "当前素材库 Core 已重启" });
  } catch (caught) {
    workspaceActionError.value = normalizeError(caught);
    notifyError("重启 Core 失败", caught);
  } finally {
    coreBusy.value = false;
  }
}

async function stopActiveCore(): Promise<void> {
  const libraryId = connection.activeLibraryId;
  if (!libraryId || coreBusy.value) return;
  coreBusy.value = true;
  workspaceActionError.value = null;
  try {
    await stopLibraryCoreAction(libraryId);
    notify({ kind: "success", title: "当前素材库 Core 已停止（其他库不受影响）" });
  } catch (caught) {
    workspaceActionError.value = normalizeError(caught);
    notifyError("停止 Core 失败", caught);
  } finally {
    coreBusy.value = false;
  }
}

async function onWorkspaceSelect(event: Event): Promise<void> {
  const select = event.target as HTMLSelectElement;
  const nextId = select.value;
  const previous = workspace.activeWorkspaceId ?? "";
  if (nextId === previous) return;
  if (!nextId) {
    select.value = previous;
    return;
  }
  select.value = previous;
  guardedSwitch(async () => {
    workspaceSwitching.value = true;
    workspaceActionError.value = null;
    clearAssetHandoff();
    clearJobHandoff();
    try {
      const ok = await enterWorkspace(nextId);
      if (!ok) {
        workspaceActionError.value =
          workspace.statusError ??
          makeError("internal", "无法进入工作区，请检查工作区定义与 Hub 状态。");
      }
    } catch (caught) {
      workspaceActionError.value = normalizeError(caught);
    } finally {
      workspaceSwitching.value = false;
    }
  });
}

async function onLibrarySelect(event: Event): Promise<void> {
  const select = event.target as HTMLSelectElement;
  const nextId = select.value;
  const previous = activeLibrarySelectValue.value;
  if (!nextId || nextId === previous) return;
  select.value = previous;
  guardedSwitch(async () => {
    workspaceSwitching.value = true;
    workspaceActionError.value = null;
    clearAssetHandoff();
    clearJobHandoff();
    try {
      const ok = await selectWorkspaceLibrary(nextId);
      if (!ok) {
        workspaceActionError.value =
          workspace.statusError ??
          makeError("internal", "无法启动目标素材库的 Core。");
      }
    } catch (caught) {
      workspaceActionError.value = normalizeError(caught);
    } finally {
      workspaceSwitching.value = false;
    }
  });
}

// --- legacy single-library switcher -----------------------------------------

const switchOpen = ref(false);
const switchBusy = ref(false);
const switchingPath = ref("");
const pickingOther = ref(false);
const confirmNewLibrary = ref(false);
const preparingNewLibrary = ref(false);
const currentLibraryPath = computed(() => connection.server?.library_path ?? "");
const switchLocked = computed(() => switchBusy.value || pickingOther.value || preparingNewLibrary.value);

function openSwitchDialog(): void {
  switchError.value = null;
  switchOpen.value = true;
}

function closeSwitchDialog(): void {
  if (switchLocked.value) return;
  switchOpen.value = false;
}

async function switchTo(path: string): Promise<void> {
  if (switchLocked.value) return;
  if (path === currentLibraryPath.value && !workspace.activeWorkspaceId) {
    switchOpen.value = false;
    return;
  }
  guardedSwitch(async () => {
    switchBusy.value = true;
    switchError.value = null;
    switchingPath.value = path;
    clearAssetHandoff();
    clearJobHandoff();
    try {
      if (workspace.activeWorkspaceId) leaveWorkspace();
      await switchLibrary(path);
      switchOpen.value = false;
    } catch (caught) {
      switchError.value = normalizeError(caught);
    } finally {
      switchBusy.value = false;
      switchingPath.value = "";
    }
  });
}

async function openOtherLibrary(): Promise<void> {
  if (switchLocked.value) return;
  if (!isDesktopAvailable()) {
    switchError.value = makeError("internal", "当前环境不能选择本地文件夹；请使用桌面应用。", {
      reason: "desktop_unavailable",
    });
    return;
  }
  pickingOther.value = true;
  switchError.value = null;
  try {
    const picked = await pickDirectory({ title: "选择要打开的素材库文件夹" });
    if (picked) {
      pickingOther.value = false;
      await switchTo(picked);
    }
  } catch (caught) {
    switchError.value = normalizeError(caught);
  } finally {
    pickingOther.value = false;
  }
}

async function leaveToWelcome(): Promise<void> {
  if (switchLocked.value) return;
  preparingNewLibrary.value = true;
  try {
    confirmNewLibrary.value = false;
    switchOpen.value = false;
    if (workspace.activeWorkspaceId) {
      leaveWorkspace();
    } else {
      await disconnect();
      clearContext();
    }
    navigation.active = "library";
  } catch (caught) {
    switchError.value = normalizeError(caught);
  } finally {
    preparingNewLibrary.value = false;
  }
}
</script>

<template>
  <div class="flex h-screen w-screen overflow-hidden bg-base-200 text-base-content">
    <div v-if="showBootLoader" class="grid h-full w-full place-items-center">
      <div class="flex items-center gap-2 text-sm text-base-content/70">
        <span class="loading loading-spinner loading-sm"></span>
        正在打开素材库…
      </div>
    </div>
    <WelcomeView v-else-if="!hasContext" />
    <template v-else>
      <aside class="flex w-56 shrink-0 flex-col border-r border-base-300 bg-base-100">
        <div class="flex items-center gap-2 px-4 py-3">
          <img src="../src-tauri/icons/32x32.png" width="24" height="24" alt="" />
          <span class="font-semibold">Shiori</span>
        </div>
        <nav class="flex-1 overflow-auto px-2">
          <ul class="menu w-full gap-0.5 p-0 text-sm">
            <li v-for="view in sidebarViews" :key="view.id">
              <button
                type="button"
                class="justify-between"
                :class="{ 'menu-active': view.id === navigation.active }"
                :title="view.hint"
                @click="navigation.active = view.id"
              >
                <span class="truncate">{{ view.label }}</span>
                <span
                  v-if="view.id === 'inbox' && attention.badgeCount > 0"
                  class="badge badge-warning badge-sm tabular-nums"
                >
                  {{ attention.badgeCount }}
                </span>
              </button>
            </li>
          </ul>
        </nav>
        <div class="min-w-0 border-t border-base-300 px-4 py-3 text-xs text-base-content/60">
          <template v-if="workspace.activeWorkspaceId">
            <div class="truncate font-medium text-base-content/80" :title="workspaceName">
              工作区：{{ workspaceName || workspace.activeWorkspaceId }}
            </div>
            <div class="truncate font-medium text-base-content/80" :title="libraryDisplayName">
              {{ libraryDisplayName }}
            </div>
            <div class="truncate font-mono" :title="libraryPath">{{ libraryPath || connection.runtimeDir }}</div>
          </template>
          <template v-else>
            <div class="truncate font-medium text-base-content/80" :title="libraryDisplayName">
              {{ libraryDisplayName }}
            </div>
            <div class="truncate font-mono" :title="libraryPath">
              {{ libraryPath || connection.runtimeDir }}
            </div>
            <div class="mt-1 text-[11px] text-base-content/50">单库兼容模式</div>
          </template>
        </div>
      </aside>
      <main class="flex min-w-0 flex-1 flex-col">
        <header class="flex items-center gap-3 border-b border-base-300 bg-base-100 px-4 py-2">
          <h1 class="shrink-0 whitespace-nowrap text-base font-semibold">{{ activeDefinition?.label }}</h1>
          <span
            class="hidden min-w-0 flex-1 truncate text-xs text-base-content/60 lg:inline"
            :title="activeDefinition?.hint"
          >
            {{ activeDefinition?.hint }}
          </span>
          <div class="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-2 text-xs">
            <template v-if="workspace.activeWorkspaceId">
              <label class="flex items-center gap-1 whitespace-nowrap">
                <span class="text-base-content/60">工作区</span>
                <select
                  class="select select-xs max-w-40"
                  :value="workspace.activeWorkspaceId"
                  :disabled="workspaceSwitching"
                  aria-label="切换工作区"
                  @change="onWorkspaceSelect"
                >
                  <option v-for="item in workspace.workspaces" :key="item.id" :value="item.id">
                    {{ item.name && item.name !== item.id ? `${item.name}（${item.id}）` : item.id }}
                  </option>
                </select>
              </label>
              <label class="flex items-center gap-1 whitespace-nowrap">
                <span class="text-base-content/60">活动库</span>
                <select
                  class="select select-xs max-w-48"
                  :value="activeLibrarySelectValue"
                  :disabled="workspaceSwitching"
                  aria-label="切换活动素材库"
                  @change="onLibrarySelect"
                >
                  <option
                    v-for="member in workspaceMembers"
                    :key="member.library_id"
                    :value="member.library_id"
                  >
                    {{ hubLibraryTitle({ alias: member.alias, name: member.name }) }}
                    {{ member.online ? "· 在线" : "· 离线" }}
                  </option>
                </select>
              </label>
              <Badge v-if="coreBadge" :text="coreBadge.text" :tone="coreBadge.tone" />
              <button
                v-if="!connection.server"
                type="button"
                class="btn btn-primary btn-xs"
                :disabled="coreBusy"
                @click="startActiveCore"
              >
                <span v-if="coreBusy" class="loading loading-spinner loading-xs"></span>
                启动 Core
              </button>
              <button
                v-else
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="coreBusy"
                @click="restartActiveCore"
                title="重启当前素材库 Core（其他库不受影响）"
              >
                重启
              </button>
              <button
                v-if="connection.server"
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="coreBusy"
                @click="stopActiveCore"
                title="停止当前素材库 Core（其他库不受影响）"
              >
                <span v-if="coreBusy" class="loading loading-spinner loading-xs"></span>
                停止
              </button>
              <button
                type="button"
                class="btn btn-outline btn-xs"
                :disabled="workspaceSwitching"
                @click="searchOpen = true"
              >
                跨库搜索
              </button>
              <button type="button" class="btn btn-ghost btn-xs" @click="openSettings('workspace')">
                管理工作区
              </button>
            </template>
            <template v-else>
              <span class="max-w-40 truncate text-base-content/70" :title="libraryPath">
                {{ libraryDisplayName }}
              </span>
              <Badge :text="status.text" :tone="status.tone" />
              <button type="button" class="btn btn-ghost btn-xs" @click="openSettings('workspace')">
                工作区与库
              </button>
              <button type="button" class="btn btn-ghost btn-xs" @click="openSwitchDialog">切换素材库</button>
            </template>
            <button
              v-if="attention.badgeCount > 0"
              type="button"
              class="btn btn-warning btn-xs"
              :title="`待审批 ${attention.pendingApprovals} 项，失败或部分失败任务 ${attention.failedJobs} 项`"
              @click="openInbox()"
            >
              待处理 {{ attention.badgeCount }}
            </button>
            <button v-if="connection.status === 'degraded'" type="button" class="btn btn-warning btn-xs" @click="reconnect">
              重新连接
            </button>
          </div>
        </header>
        <div v-if="headerWorkspaceError" class="px-4 pt-3">
          <ErrorNotice
            :error="headerWorkspaceError"
            title="工作区或素材库 Core 操作失败"
            compact
          />
        </div>
        <div v-if="connection.status === 'degraded' && connection.error" class="px-4 pt-3">
          <ErrorNotice :error="connection.error" title="与 Core 的连接已中断，界面保留当前状态" />
        </div>
        <div ref="contentRef" class="min-h-0 flex-1 overflow-auto p-4">
          <div
            v-if="workspaceConnecting"
            class="flex items-center justify-center gap-2 py-16 text-sm text-base-content/70"
          >
            <span class="loading loading-spinner loading-sm"></span>
            正在连接素材库 Core…
          </div>
          <div
            v-else-if="workspaceLibraryOffline && !(navigation.active === 'settings' && navigation.settingsSection === 'workspace')"
            class="mx-auto flex max-w-xl flex-col gap-3"
          >
            <section class="card bg-base-100 shadow-sm">
              <div class="card-body gap-3">
                <h2 class="text-base font-semibold">当前素材库 Core 离线</h2>
                <p class="text-sm text-base-content/70">
                  活动素材库 <span class="font-medium text-base-content">{{ libraryDisplayName }}</span>
                  <span v-if="connection.activeLibraryId" class="font-mono text-xs text-base-content/60">
                    （{{ connection.activeLibraryId }}）
                  </span>
                  的 Core 当前不可达。可手动启动；切换工作区/活动库不会停止其他库的 Core。
                </p>
                <ErrorNotice
                  v-if="connection.error"
                  :error="connection.error"
                  title="最近一次启动/连接失败"
                />
                <ErrorNotice
                  v-if="workspace.statusError"
                  :error="workspace.statusError"
                  title="工作区状态错误"
                  compact
                />
                <div class="flex flex-wrap gap-2">
                  <button
                    type="button"
                    class="btn btn-primary btn-sm"
                    :disabled="coreBusy"
                    @click="startActiveCore"
                  >
                    <span v-if="coreBusy" class="loading loading-spinner loading-xs"></span>
                    启动 Core
                  </button>
                  <button type="button" class="btn btn-outline btn-sm" @click="openSettings('workspace')">
                    工作区与库管理
                  </button>
                  <button type="button" class="btn btn-ghost btn-sm" @click="leaveToWelcome">
                    返回欢迎页
                  </button>
                </div>
              </div>
            </section>
          </div>
          <KeepAlive v-else>
            <component :is="currentView" :key="viewKey" />
          </KeepAlive>
        </div>
      </main>

      <WorkspaceSearchDialog :open="searchOpen" @close="searchOpen = false" />

      <dialog class="modal" :class="{ 'modal-open': switchOpen }">
        <div class="modal-box max-w-xl">
          <h3 class="text-lg font-semibold">切换素材库</h3>
          <p class="mt-1 text-xs text-base-content/60">
            切换只改变窗口的活动库上下文，不会停止当前或其他素材库的 Core/MCP 服务；未保存的编辑请先处理。
          </p>
          <div v-if="switchError" class="mt-3">
            <ErrorNotice :error="switchError" title="切换素材库失败" />
          </div>
          <div class="mt-4 flex flex-wrap gap-2">
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="switchLocked"
              @click="openOtherLibrary"
            >
              <span v-if="pickingOther" class="loading loading-spinner loading-xs"></span>
              {{ pickingOther ? "选择中…" : "打开其他素材库…" }}
            </button>
            <button
              type="button"
              class="btn btn-outline btn-sm"
              :disabled="switchLocked"
              @click="confirmNewLibrary = true"
            >
              新建素材库…
            </button>
          </div>
          <div class="divider my-2 text-xs">最近使用的素材库（单库模式）</div>
          <ul class="flex max-h-72 flex-col gap-1 overflow-auto">
            <li
              v-for="entry in preferences.recent_libraries"
              :key="entry.path"
              class="flex min-w-0 items-center gap-2 rounded-box border border-base-300 px-2 py-1.5"
            >
              <div class="min-w-0 flex-1">
                <div class="truncate text-sm font-medium">
                  {{ entry.name }}
                  <span v-if="entry.path === currentLibraryPath" class="ml-1 text-xs text-base-content/50">当前</span>
                </div>
                <div class="truncate font-mono text-[11px] text-base-content/60" :title="entry.path">{{ entry.path }}</div>
              </div>
              <button
                type="button"
                class="btn btn-primary btn-xs shrink-0"
                :disabled="switchLocked || entry.path === currentLibraryPath"
                @click="switchTo(entry.path)"
              >
                <span v-if="switchingPath === entry.path" class="loading loading-spinner loading-xs"></span>
                {{ switchingPath === entry.path ? "切换中…" : "切换" }}
              </button>
            </li>
          </ul>
          <p v-if="preferences.recent_libraries.length === 0" class="mt-2 text-sm text-base-content/60">
            还没有其他最近素材库。
          </p>
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="switchLocked" @click="closeSwitchDialog">关闭</button>
          </div>
        </div>
        <div class="modal-backdrop" @click="closeSwitchDialog"></div>
      </dialog>

      <ConfirmDialog
        :open="confirmNewLibrary"
        title="新建素材库（返回欢迎页）"
        message="返回欢迎页只断开当前窗口的活动库上下文，不会停止后台 Core 或桌面托管的 MCP 服务；已保存的数据不受影响。确定继续吗？"
        confirm-label="返回欢迎页"
        :busy="preparingNewLibrary"
        @confirm="leaveToWelcome"
        @cancel="confirmNewLibrary = false"
      />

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
        @confirm="confirmPendingSwitch"
        @cancel="pendingSwitch = null"
      />
    </template>
    <div
      v-if="importDrop.dragging && connection.server"
      class="pointer-events-none fixed inset-0 z-40 grid place-items-center bg-primary/10 backdrop-blur-[1px]"
    >
      <div class="rounded-box border-2 border-dashed border-primary bg-base-100/95 px-6 py-4 text-center shadow-xl">
        <div class="text-base font-semibold">松开即可导入</div>
        <div class="mt-1 text-xs text-base-content/70">
          支持 PNG 图片或文件夹；松开后会打开导入页（导入到当前活动库）。
        </div>
      </div>
    </div>
    <ToastStack />
  </div>
</template>
