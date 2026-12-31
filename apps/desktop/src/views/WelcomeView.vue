<script setup lang="ts">
import { computed, onMounted, ref } from "vue";

import ErrorNotice from "../components/ui/ErrorNotice.vue";
import PathField from "../components/ui/PathField.vue";
import WorkspaceManager from "../components/workspace/WorkspaceManager.vue";
import {
  desktopInfo as fetchDesktopInfo,
  isDesktopAvailable,
  pickDirectory,
} from "../core/shell/desktop.ts";
import { formatTime } from "../core/format.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError, DesktopInfo, RecentLibrary } from "../core/types/index.ts";
import {
  RUNTIME_DIR_RULES,
  boot,
  connectRunning,
  connection,
  createLibrary,
  openLibrary,
} from "../stores/connection.ts";
import { notifyError } from "../stores/notice.ts";
import { preferences, removeRecentLibrary } from "../stores/preferences.ts";
import {
  activeWorkspaceLibrary,
  enterWorkspace,
  leaveWorkspace,
  refreshWorkspaces,
  workspace,
} from "../stores/workspace.ts";
import { hubLibraryTitle } from "../core/shell/hub.ts";

const desktopAvailable = isDesktopAvailable();

const info = ref<DesktopInfo | null>(null);
const infoError = ref<ApiError | null>(null);
let infoPromise: Promise<void> | null = null;

const openError = ref<ApiError | null>(null);
const openExistingStage = ref<"idle" | "picking" | "opening">("idle");
const openingPath = ref("");
const removingPath = ref("");
const openBusy = computed(() => openExistingStage.value !== "idle" || openingPath.value !== "");

const createOpen = ref(false);
const createBusy = ref(false);
const createName = ref("素材库");
const createParent = ref("");
const createError = ref<ApiError | null>(null);

const runtimeDir = ref("");
const connectBusy = ref(false);
const connectError = ref<ApiError | null>(null);

const workspaceManagerOpen = ref(false);
const workspaceEntering = ref("");
const workspaceEnterError = ref<ApiError | null>(null);
const workspaceListLoading = ref(false);

const defaultParent = computed(() => info.value?.default_library_parent ?? "");

const nameIssue = computed<string | null>(() => {
  const name = createName.value.trim();
  if (!name) return "请输入素材库名称。";
  if (/[\\/]/.test(name)) return "素材库名称不能包含 / 或 \\。";
  if (name === "." || name === "..") return "素材库名称无效，请换一个名称。";
  if (/[\u0000-\u001f]/.test(name)) return "素材库名称包含无效字符。";
  return null;
});

const parentIssue = computed<string | null>(() =>
  createParent.value.trim() ? null : "请选择或填写素材库所在的父文件夹。",
);

const createValidation = computed<string | null>(() => nameIssue.value ?? parentIssue.value);

const resolvedTarget = computed(() => {
  const name = createName.value.trim();
  const parent = createParent.value.trim();
  if (!name || !parent || nameIssue.value) return "";
  return joinLibraryPath(parent, name, info.value);
});

const startupError = computed<{ error: ApiError; title: string } | null>(() => {
  if (connection.bootError) {
    return { error: connection.bootError, title: "自动打开上次素材库失败" };
  }
  if (connection.status !== "connected" && connection.error && !connectError.value) {
    return { error: connection.error, title: "无法连接到 Core" };
  }
  return null;
});
const startupHint = computed(() => errorHint(startupError.value?.error));
const openErrorHint = computed(() => errorHint(openError.value));
const createErrorHint = computed(() => errorHint(createError.value));
const connectErrorHint = computed(() => errorHint(connectError.value));

function joinLibraryPath(parent: string, name: string, desktop: DesktopInfo | null): string {
  const base = parent.trim();
  const child = name.trim();
  if (!base) return child;
  if (!child) return base;
  let separator = "/";
  if (base.includes("\\") && !base.includes("/")) {
    separator = "\\";
  } else if (base.includes("/")) {
    separator = "/";
  } else if (/^[A-Za-z]:/.test(base) || (desktop?.platform ?? "").toLowerCase().includes("win")) {
    separator = "\\";
  }
  const hasTrailing = /[\\/]$/.test(base);
  return `${base}${hasTrailing ? "" : separator}${child}`;
}

function errorHint(error: ApiError | null | undefined): string {
  if (!error) return "";
  const reason = typeof error.details.reason === "string" ? error.details.reason : "";
  switch (reason) {
    case "not_a_library":
      return "所选文件夹不是 Shiori 素材库（缺少 library.json）。请选择正确的素材库文件夹，或新建一个素材库。";
    case "library_exists":
      return "这个文件夹已经是 Shiori 素材库，可以直接使用「打开已有素材库」。";
    case "target_not_empty":
      return "目标文件夹已存在且不是空的，请换一个位置或修改素材库名称。";
    case "not_directory":
      return "目标路径不是文件夹，请重新选择位置。";
    case "not_absolute":
      return "路径需要使用绝对路径。";
    case "not_readable":
      return "无法读取目标文件夹，请检查权限后重试。";
    case "missing_field":
      return error.details.field === "library_dir" ? "请选择素材库文件夹。" : "";
    default:
      return "";
  }
}

function dismissStartupError(): void {
  connection.bootError = null;
  connection.error = null;
  connectError.value = null;
  if (connection.bootState === "error") connection.bootState = "ready";
}

async function loadDesktopInfo(): Promise<void> {
  if (!desktopAvailable || info.value || infoPromise) return infoPromise ?? undefined;
  infoError.value = null;
  infoPromise = (async () => {
    try {
      const loaded = await fetchDesktopInfo();
      info.value = loaded;
      if (!createParent.value.trim() && loaded.default_library_parent) {
        createParent.value = loaded.default_library_parent;
      }
    } catch (caught) {
      infoError.value = normalizeError(caught);
    } finally {
      infoPromise = null;
    }
  })();
  return infoPromise;
}

function retryBoot(): void {
  void boot();
}

function openCreate(): void {
  if (!desktopAvailable) return;
  createError.value = null;
  createName.value = "素材库";
  if (!createParent.value.trim() && defaultParent.value) createParent.value = defaultParent.value;
  createOpen.value = true;
  void loadDesktopInfo();
}

function closeCreate(): void {
  if (createBusy.value) return;
  createOpen.value = false;
}

async function submitCreate(): Promise<void> {
  if (createBusy.value || createValidation.value !== null) return;
  const target = resolvedTarget.value;
  if (!target) return;
  dismissStartupError();
  leaveWorkspace();
  createBusy.value = true;
  createError.value = null;
  try {
    await createLibrary(target);
    createOpen.value = false;
  } catch (caught) {
    createError.value = normalizeError(caught);
  } finally {
    createBusy.value = false;
  }
}

async function openExisting(): Promise<void> {
  if (!desktopAvailable || openBusy.value) return;
  dismissStartupError();
  openError.value = null;
  openExistingStage.value = "picking";
  try {
    const picked = await pickDirectory({ title: "选择已有素材库文件夹" });
    if (!picked) return;
    openExistingStage.value = "opening";
    leaveWorkspace();
    await openLibrary(picked);
  } catch (caught) {
    openError.value = normalizeError(caught);
  } finally {
    openExistingStage.value = "idle";
  }
}

async function openRecent(entry: RecentLibrary): Promise<void> {
  if (!desktopAvailable || openBusy.value) return;
  dismissStartupError();
  openError.value = null;
  openingPath.value = entry.path;
  try {
    leaveWorkspace();
    await openLibrary(entry.path);
  } catch (caught) {
    openError.value = normalizeError(caught);
  } finally {
    openingPath.value = "";
  }
}

async function removeRecent(path: string): Promise<void> {
  if (removingPath.value) return;
  removingPath.value = path;
  try {
    await removeRecentLibrary(path);
  } catch (caught) {
    notifyError("移除最近素材库失败", caught);
  } finally {
    removingPath.value = "";
  }
}

async function submitConnect(): Promise<void> {
  if (connectBusy.value) return;
  dismissStartupError();
  connectBusy.value = true;
  connectError.value = null;
  try {
    leaveWorkspace();
    const connected = await connectRunning(runtimeDir.value.trim() || undefined);
    if (!connected) connectError.value = connection.error;
  } catch (caught) {
    connectError.value = normalizeError(caught);
  } finally {
    connectBusy.value = false;
  }
}

async function loadWorkspaceList(): Promise<void> {
  if (!desktopAvailable) return;
  workspaceListLoading.value = true;
  try {
    await refreshWorkspaces();
  } finally {
    workspaceListLoading.value = false;
  }
}

async function openWorkspace(workspaceId: string): Promise<void> {
  if (workspaceEntering.value) return;
  workspaceEntering.value = workspaceId;
  workspaceEnterError.value = null;
  try {
    const entered = await enterWorkspace(workspaceId);
    if (!entered) {
      workspaceEnterError.value =
        workspace.statusError ??
        normalizeError(new Error("无法进入工作区，请检查工作区成员与 Hub 状态。"));
    }
  } catch (caught) {
    workspaceEnterError.value = normalizeError(caught);
  } finally {
    workspaceEntering.value = "";
  }
}

onMounted(() => {
  if (desktopAvailable) {
    void loadDesktopInfo();
    void loadWorkspaceList();
  }
});
</script>

<template>
  <main class="h-full w-full overflow-auto bg-base-200">
    <div class="mx-auto flex w-full max-w-4xl flex-col gap-4 p-4 sm:p-6">
      <section class="card bg-base-100 shadow-sm">
        <div class="card-body gap-4 p-5 sm:p-6">
          <div class="flex items-center gap-3">
            <img src="../../src-tauri/icons/128x128.png" width="56" height="56" alt="" />
            <div class="min-w-0">
              <h1 class="text-2xl font-semibold">Shiori</h1>
              <p class="text-sm text-base-content/70">把素材库交给 AI，同时保留你的控制权</p>
            </div>
          </div>
          <p class="text-sm text-base-content/70">
            选择一个本地素材库开始：第一次使用可以创建新素材库，已有素材库可以直接打开。
          </p>

          <div v-if="startupError" class="flex flex-col gap-2">
            <ErrorNotice :error="startupError.error" :title="startupError.title" />
            <p v-if="startupHint" class="text-xs text-base-content/70">{{ startupHint }}</p>
            <p v-if="connection.bootState === 'error'" class="text-xs text-base-content/70">
              如果上次的素材库已被移动或删除，请在下方选择其他素材库，或新建素材库。
            </p>
            <div>
              <button
                type="button"
                class="btn btn-primary btn-sm"
                :disabled="connection.status === 'connecting' || connection.bootState === 'booting'"
                @click="retryBoot"
              >
                <span
                  v-if="connection.status === 'connecting' || connection.bootState === 'booting'"
                  class="loading loading-spinner loading-xs"
                ></span>
                重试
              </button>
            </div>
          </div>

          <div v-if="!desktopAvailable" class="alert alert-info alert-soft text-sm">
            <div>
              <div class="font-medium">当前是浏览器联调环境</div>
              <p class="mt-0.5 text-base-content/70">
                创建、打开本地素材库和系统文件夹对话框仅在桌面应用中可用。{{
                  connection.transport === "dev-bridge"
                    ? "可展开下方「连接已运行的 Core（高级）」，连接已在终端启动的 Core（开发联调桥已启用）；"
                    : "若启用开发联调桥，可展开下方「连接已运行的 Core（高级）」连接已运行的 Core；"
                }}完整功能请使用桌面应用。
              </p>
            </div>
          </div>

          <div class="flex flex-col gap-2 rounded-box border border-base-300 bg-base-200/40 p-4">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h2 class="text-base font-semibold">工作区（多库只读控制台）</h2>
                <p class="text-xs text-base-content/70">
                  工作区组合多个已注册素材库并提供默认库；关闭桌面后各库 Core 仍独立运行。AI 可通过工作区只读模式跨库检索，写操作仍按单库会话权限执行。
                </p>
              </div>
              <div class="flex flex-wrap gap-1">
                <button
                  type="button"
                  class="btn btn-ghost btn-xs"
                  :disabled="!desktopAvailable || workspaceListLoading"
                  @click="loadWorkspaceList"
                >
                  {{ workspaceListLoading ? "刷新中…" : "刷新" }}
                </button>
                <button
                  type="button"
                  class="btn btn-outline btn-xs"
                  :disabled="!desktopAvailable"
                  @click="workspaceManagerOpen = true"
                >
                  管理工作区与素材库…
                </button>
              </div>
            </div>
            <ErrorNotice v-if="workspace.error" :error="workspace.error" title="读取工作区失败" compact />
            <ErrorNotice v-if="workspaceEnterError" :error="workspaceEnterError" title="进入工作区失败" compact />
            <div v-if="!desktopAvailable" class="text-xs text-base-content/50">
              工作区与多库管理仅在桌面应用中可用。
            </div>
            <div v-else-if="workspace.workspaces.length === 0 && !workspace.loading" class="text-xs text-base-content/60">
              还没有工作区。可先打开「管理工作区与素材库…」注册素材库并创建工作区；下方单库模式仍可正常使用。
            </div>
            <ul v-else class="flex flex-col gap-1.5">
              <li
                v-for="item in workspace.workspaces"
                :key="item.id"
                class="flex min-w-0 flex-wrap items-center gap-2 rounded-box border border-base-300 bg-base-100 px-2.5 py-2"
              >
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="truncate text-sm font-medium">{{ item.name || item.id }}</span>
                    <span class="font-mono text-[11px] text-base-content/50">{{ item.id }}</span>
                    <span class="badge badge-ghost badge-xs">默认 {{ item.default_library }}</span>
                  </div>
                  <div class="mt-0.5 flex flex-wrap gap-1 text-[11px] text-base-content/60">
                    <span
                      v-for="member in item.libraries"
                      :key="`${member.library_alias}:${member.library_id}`"
                      class="font-mono"
                    >
                      {{ member.library_alias }}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  class="btn btn-primary btn-xs shrink-0"
                  :disabled="workspaceEntering !== ''"
                  @click="openWorkspace(item.id)"
                >
                  <span v-if="workspaceEntering === item.id" class="loading loading-spinner loading-xs"></span>
                  {{ workspaceEntering === item.id ? "进入中…" : "进入工作区" }}
                </button>
              </li>
            </ul>
            <div v-if="workspace.activeWorkspaceId && activeWorkspaceLibrary" class="text-xs text-base-content/60">
              上次活动工作区：<span class="font-mono">{{ workspace.activeWorkspaceId }}</span>
              · 活动库：{{ hubLibraryTitle({ alias: activeWorkspaceLibrary.alias, name: activeWorkspaceLibrary.name }) }}
            </div>
          </div>

          <div class="grid gap-3 sm:grid-cols-2">
            <div class="flex flex-col gap-2 rounded-box border border-base-300 bg-base-200/40 p-4">
              <h2 class="text-base font-semibold">创建新素材库</h2>
              <p class="text-xs text-base-content/70">
                为一个新项目创建本地素材库文件夹。填写名称并选择存放位置即可开始。
              </p>
              <button
                type="button"
                class="btn btn-primary btn-sm mt-auto self-start"
                :disabled="!desktopAvailable"
                :title="!desktopAvailable ? '浏览器联调环境不能创建本地素材库，请使用桌面应用' : undefined"
                @click="openCreate"
              >
                创建新素材库
              </button>
            </div>
            <div class="flex flex-col gap-2 rounded-box border border-base-300 bg-base-200/40 p-4">
              <h2 class="text-base font-semibold">打开已有素材库（单库兼容）</h2>
              <p class="text-xs text-base-content/70">
                选择一个已有的 Shiori 素材库文件夹，Core 会在后台启动并保持运行；切换库不会停止其他库的 Core。
              </p>
              <button
                type="button"
                class="btn btn-outline btn-sm mt-auto self-start"
                :disabled="!desktopAvailable || openBusy"
                :title="!desktopAvailable ? '浏览器联调环境不能打开本地素材库，请使用桌面应用' : undefined"
                @click="openExisting"
              >
                <span v-if="openExistingStage !== 'idle'" class="loading loading-spinner loading-xs"></span>
                {{
                  openExistingStage === "picking"
                    ? "选择文件夹中…"
                    : openExistingStage === "opening"
                      ? "打开中…"
                      : "打开已有素材库"
                }}
              </button>
            </div>
          </div>

          <ErrorNotice v-if="openError" :error="openError" title="打开素材库失败" />
          <p v-if="openErrorHint" class="text-xs text-base-content/70">{{ openErrorHint }}</p>
        </div>
      </section>

      <section class="card bg-base-100 shadow-sm">
        <div class="card-body gap-2 p-4 sm:p-5">
          <div class="flex items-center justify-between gap-2">
            <h2 class="text-base font-semibold">最近使用的素材库</h2>
            <span v-if="preferences.recent_libraries.length > 0" class="text-xs text-base-content/50">
              {{ preferences.recent_libraries.length }} 个
            </span>
          </div>
          <p v-if="preferences.recent_libraries.length === 0" class="text-xs text-base-content/60">
            还没有最近使用的素材库；创建或打开一个后会显示在这里。
          </p>
          <ul v-else class="flex flex-col gap-1.5">
            <li
              v-for="entry in preferences.recent_libraries"
              :key="entry.path"
              class="flex min-w-0 items-center gap-2 rounded-box border border-base-300 px-2.5 py-2"
            >
              <div class="min-w-0 flex-1">
                <div class="truncate text-sm font-medium">{{ entry.name }}</div>
                <div class="truncate font-mono text-[11px] text-base-content/60" :title="entry.path">
                  {{ entry.path }}
                </div>
                <div class="text-[11px] text-base-content/50">上次打开：{{ formatTime(entry.last_opened_at) }}</div>
              </div>
              <button
                type="button"
                class="btn btn-primary btn-xs shrink-0"
                :disabled="!desktopAvailable || openBusy"
                @click="openRecent(entry)"
              >
                <span v-if="openingPath === entry.path" class="loading loading-spinner loading-xs"></span>
                {{ openingPath === entry.path ? "打开中…" : "打开" }}
              </button>
              <button
                type="button"
                class="btn btn-ghost btn-xs shrink-0 text-base-content/60"
                :disabled="removingPath === entry.path"
                :title="`从最近列表移除 ${entry.name}`"
                @click="removeRecent(entry.path)"
              >
                <span v-if="removingPath === entry.path" class="loading loading-spinner loading-xs"></span>
                移除
              </button>
            </li>
          </ul>
        </div>
      </section>

      <section class="card bg-base-100 shadow-sm">
        <div class="card-body p-4 sm:p-5">
          <details>
            <summary class="cursor-pointer text-sm font-medium">连接已运行的 Core（高级）</summary>
            <form class="mt-3 flex flex-col gap-3" @submit.prevent="submitConnect">
              <p class="text-xs text-base-content/60">
                当 Core 已在终端或后台运行时，可以在这里连接它。运行时目录留空时按默认规则查找。
              </p>
              <div class="form-control">
                <span class="mb-1 text-xs text-base-content/60">运行时目录（可选）</span>
                <PathField
                  v-model="runtimeDir"
                  picker="directory"
                  title="选择运行时目录"
                  placeholder="留空使用默认运行时目录"
                  :disabled="connectBusy"
                />
              </div>
              <div class="flex flex-wrap items-center gap-2">
                <button
                  type="submit"
                  class="btn btn-outline btn-sm"
                  :disabled="connectBusy || connection.status === 'connecting'"
                >
                  <span
                    v-if="connectBusy || connection.status === 'connecting'"
                    class="loading loading-spinner loading-xs"
                  ></span>
                  连接
                </button>
                <span
                  v-if="!desktopAvailable && connection.transport === 'dev-bridge'"
                  class="text-xs text-base-content/60"
                >
                  浏览器联调模式会忽略该目录，直接连接当前运行中的 Core。
                </span>
              </div>
              <ErrorNotice v-if="connectError" :error="connectError" title="连接 Core 失败" />
              <p v-if="connectErrorHint" class="text-xs text-base-content/70">{{ connectErrorHint }}</p>
              <div class="text-xs text-base-content/60">
                <div class="mb-1">运行时目录解析顺序：</div>
                <ol class="list-decimal space-y-0.5 pl-5">
                  <li v-for="rule in RUNTIME_DIR_RULES" :key="rule">{{ rule }}</li>
                </ol>
              </div>
            </form>
          </details>
        </div>
      </section>

      <p class="pb-2 text-center text-[11px] text-base-content/50">
        关闭窗口后 Core 可继续在后台为 AI 服务；可在「设置 > 系统与诊断」停止 Core 或切换素材库。
      </p>
    </div>

    <dialog class="modal" :class="{ 'modal-open': workspaceManagerOpen }" aria-label="工作区与素材库管理">
      <div class="modal-box max-h-[92vh] w-[min(72rem,calc(100vw-2rem))] max-w-none overflow-y-auto">
        <div class="mb-2 flex items-center justify-between gap-2">
          <h3 class="text-lg font-semibold">工作区与素材库管理</h3>
          <button type="button" class="btn btn-ghost btn-sm" @click="workspaceManagerOpen = false">关闭</button>
        </div>
        <WorkspaceManager v-if="workspaceManagerOpen" />
      </div>
      <div class="modal-backdrop" @click="workspaceManagerOpen = false"></div>
    </dialog>

    <dialog class="modal" :class="{ 'modal-open': createOpen }">
      <div class="modal-box max-w-xl">
        <h3 class="text-lg font-semibold">创建新素材库</h3>
        <p class="mt-1 text-xs text-base-content/60">
          选择一个位置并填写名称；Shiori 会在该位置下创建新的素材库文件夹。
        </p>
        <form class="mt-4 flex flex-col gap-3" @submit.prevent="submitCreate">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">名称</span>
            <input
              v-model="createName"
              class="input input-sm w-full"
              :disabled="createBusy"
              placeholder="素材库"
            />
            <span class="mt-1 text-[11px] text-base-content/50">名称不能为空，也不能包含 / 或 \。</span>
            <span v-if="nameIssue" class="mt-1 text-xs text-error">{{ nameIssue }}</span>
          </label>
          <div class="form-control">
            <span class="mb-1 text-xs text-base-content/60">位置（父文件夹）</span>
            <PathField
              v-model="createParent"
              picker="directory"
              title="选择素材库所在文件夹"
              placeholder="选择一个文件夹或输入绝对路径"
              :disabled="createBusy"
            />
            <span v-if="defaultParent" class="mt-1 text-[11px] text-base-content/50">
              默认位置：{{ defaultParent }}
            </span>
            <span v-if="parentIssue" class="mt-1 text-[11px] text-base-content/50">{{ parentIssue }}</span>
          </div>
          <div class="rounded-box border border-base-300 bg-base-200/60 p-2.5 text-xs">
            <div class="text-base-content/60">将创建到：</div>
            <div class="mt-0.5 font-mono break-all">{{ resolvedTarget || "（请先填写名称与位置）" }}</div>
          </div>
          <ErrorNotice v-if="infoError" :error="infoError" title="读取默认位置失败" compact />
          <ErrorNotice v-if="createError" :error="createError" title="创建素材库失败" />
          <p v-if="createErrorHint" class="text-xs text-base-content/70">{{ createErrorHint }}</p>
          <div class="modal-action">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="createBusy" @click="closeCreate">取消</button>
            <button
              type="submit"
              class="btn btn-primary btn-sm"
              :disabled="createBusy || createValidation !== null"
            >
              <span v-if="createBusy" class="loading loading-spinner loading-xs"></span>
              {{ createBusy ? "正在创建…" : "创建素材库" }}
            </button>
          </div>
        </form>
      </div>
      <div class="modal-backdrop" @click="!createBusy && closeCreate()"></div>
    </dialog>
  </main>
</template>
