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
import { isDesktopAvailable, pickDirectory } from "./core/shell/desktop.ts";
import { makeError, normalizeError } from "./core/transport.ts";
import type { ApiError } from "./core/types/index.ts";
import { attention, refreshAttention, resetAttention, startAttention, stopAttention } from "./stores/attention.ts";
import { loadCollections, resetCollections } from "./stores/collections.ts";
import {
  boot,
  connection,
  connectRunning,
  libraryDisplayName,
  stopCore,
  switchLibrary,
} from "./stores/connection.ts";
import { events, latestEventSeq, startEvents, stopEvents } from "./stores/events.ts";
import { resetFacets } from "./stores/facets.ts";
import {
  clearImportDrop,
  importDrop,
  queueImportDropPaths,
  setImportDragging,
} from "./stores/importDrop.ts";
import { VIEWS, navigation, openImport, openInbox, type ViewId } from "./stores/navigation.ts";
import { preferences } from "./stores/preferences.ts";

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
const showBootLoader = computed(
  () => !connection.server && (connection.bootState === "idle" || connection.bootState === "booting"),
);
const sidebarViews = VIEWS;
const contentRef = ref<HTMLElement | null>(null);
let activeLibraryId = "";
let unlistenDragDrop: (() => void) | null = null;
let dragDropGeneration = 0;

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
  () => connection.status,
  async (value) => {
    if (value !== "connected") {
      setImportDragging(false);
      stopEvents();
      stopAttention();
      if (!connection.server) {
        activeLibraryId = "";
        clearImportDrop();
        resetAttention();
        resetCollections();
        resetFacets();
      }
      return;
    }
    const libraryId = connection.server?.server.library_id ?? "";
    if (libraryId !== activeLibraryId) {
      activeLibraryId = libraryId;
      resetCollections();
      resetFacets();
    }
    const epoch = connection.epoch;
    let fromSeq = connection.server?.server.event_seq;
    if (fromSeq === undefined) {
      try {
        fromSeq = await latestEventSeq();
      } catch {
        fromSeq = 0;
      }
    }
    if (epoch !== connection.epoch || connection.status !== "connected") return;
    startEvents(fromSeq);
    void loadCollections(true);
    startAttention();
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
  stopEvents();
  stopAttention();
});

async function reconnect(): Promise<void> {
  await connectRunning(connection.runtimeDir);
}

// --- library switcher and creation hand-off ----------------------------------

const switchOpen = ref(false);
const switchBusy = ref(false);
const switchError = ref<ApiError | null>(null);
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
  if (path === currentLibraryPath.value) {
    switchOpen.value = false;
    return;
  }
  switchBusy.value = true;
  switchError.value = null;
  switchingPath.value = path;
  try {
    await switchLibrary(path);
    switchOpen.value = false;
  } catch (caught) {
    switchError.value = normalizeError(caught);
  } finally {
    switchBusy.value = false;
    switchingPath.value = "";
  }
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

async function stopForNewLibrary(): Promise<void> {
  if (switchLocked.value) return;
  preparingNewLibrary.value = true;
  switchError.value = null;
  try {
    await stopCore();
    confirmNewLibrary.value = false;
    switchOpen.value = false;
    navigation.active = "library";
  } catch (caught) {
    confirmNewLibrary.value = false;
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
    <WelcomeView v-else-if="!connection.server" />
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
          <div class="truncate font-medium text-base-content/80" :title="libraryDisplayName">
            {{ libraryDisplayName }}
          </div>
          <div class="truncate font-mono" :title="connection.server?.library_path">
            {{ connection.server?.library_path }}
          </div>
        </div>
      </aside>
      <main class="flex min-w-0 flex-1 flex-col">
        <header class="flex items-center gap-3 border-b border-base-300 bg-base-100 px-4 py-2">
          <h1 class="shrink-0 whitespace-nowrap text-base font-semibold">{{ activeDefinition?.label }}</h1>
          <span
            class="hidden min-w-0 flex-1 truncate text-xs text-base-content/60 sm:inline"
            :title="activeDefinition?.hint"
          >
            {{ activeDefinition?.hint }}
          </span>
          <div class="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-2 text-xs">
            <span class="max-w-40 truncate text-base-content/70" :title="connection.server?.library_path">
              {{ libraryDisplayName }}
            </span>
            <Badge :text="status.text" :tone="status.tone" />
            <button
              v-if="attention.badgeCount > 0"
              type="button"
              class="btn btn-warning btn-xs"
              :title="`待审批 ${attention.pendingApprovals} 项，失败或部分失败任务 ${attention.failedJobs} 项`"
              @click="openInbox()"
            >
              待处理 {{ attention.badgeCount }}
            </button>
            <button type="button" class="btn btn-ghost btn-xs" @click="openSwitchDialog">切换素材库</button>
            <button v-if="connection.status === 'degraded'" type="button" class="btn btn-warning btn-xs" @click="reconnect">
              重新连接
            </button>
          </div>
        </header>
        <div v-if="connection.status === 'degraded' && connection.error" class="px-4 pt-3">
          <ErrorNotice :error="connection.error" title="与 Core 的连接已中断，界面保留当前状态" />
        </div>
        <div ref="contentRef" class="min-h-0 flex-1 overflow-auto p-4">
          <KeepAlive>
            <component :is="currentView" :key="navigation.active" />
          </KeepAlive>
        </div>
      </main>

      <dialog class="modal" :class="{ 'modal-open': switchOpen }">
        <div class="modal-box max-w-xl">
          <h3 class="text-lg font-semibold">切换素材库</h3>
          <p class="mt-1 text-xs text-base-content/60">
            切换会停止当前 Core 并启动目标素材库；未保存的编辑请先处理。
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
          <div class="divider my-2 text-xs">最近使用的素材库</div>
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
        title="新建素材库"
        message="创建新素材库前需要先停止当前 Core 并返回欢迎页。正在使用当前素材库的 AI 连接会中断；已保存的数据不受影响。确定继续吗？"
        confirm-label="停止并返回欢迎页"
        danger
        :busy="preparingNewLibrary"
        @confirm="stopForNewLibrary"
        @cancel="confirmNewLibrary = false"
      />
    </template>
    <div
      v-if="importDrop.dragging && connection.server"
      class="pointer-events-none fixed inset-0 z-40 grid place-items-center bg-primary/10 backdrop-blur-[1px]"
    >
      <div class="rounded-box border-2 border-dashed border-primary bg-base-100/95 px-6 py-4 text-center shadow-xl">
        <div class="text-base font-semibold">松开即可导入</div>
        <div class="mt-1 text-xs text-base-content/70">
          支持 PNG 图片或文件夹；松开后会打开导入页。
        </div>
      </div>
    </div>
    <ToastStack />
  </div>
</template>
