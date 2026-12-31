<script setup lang="ts">
import { computed, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import StepIndicator from "../ui/StepIndicator.vue";
import {
  desktopInfo,
  isDesktopAvailable,
  mcpConfigInstall,
  mcpConfigPreview,
  mcpHttpStart,
  mcpHttpStatus,
  mcpHttpStop,
  pickFile,
  pickMcpConfigTarget,
  saveTextFile,
} from "../../core/shell/desktop.ts";
import {
  MCP_CLIENT_PRESETS,
  buildMcpConfigDocument,
  buildMcpHttpConfigDocument,
  buildMcpHttpServerEntry,
  buildMcpServerEntry,
  buildWorkspaceMcpConfigDocument,
  buildWorkspaceMcpServerEntry,
  findMcpClientPreset,
  maskTokenInConfig,
  mcpServerKeyForProfile,
  needsExplicitRuntimeDir,
  suggestAgentName,
  suggestPrincipalId,
  type McpClientPreset,
  type McpServerConfigEntry,
} from "../../core/agents/mcpConfig.ts";
import {
  desktopUnavailableError,
  normalizeError,
} from "../../core/transport.ts";
import type {
  AgentProfile,
  ApiError,
  DesktopInfo,
  McpConfigInstallResult,
  McpConfigPreviewResult,
  McpHttpEndpoint,
  McpTransport,
} from "../../core/types/index.ts";
import { connection, libraryPath } from "../../stores/connection.ts";
import { notify, notifyError } from "../../stores/notice.ts";
import { preferences, upsertAgentProfile } from "../../stores/preferences.ts";
import { activeWorkspace, refreshWorkspaces, workspace } from "../../stores/workspace.ts";

type ConnectScope = "workspace" | "library";

const props = defineProps<{
  open: boolean;
  /** Saved profile: opens directly on the client config step with a stable principal id. */
  existingProfile?: AgentProfile | null;
}>();

const emit = defineEmits<{ close: []; saved: [profile: AgentProfile] }>();

const STEPS = [
  { label: "命名与客户端", hint: "选择范围、客户端并起个名字" },
  { label: "配置客户端", hint: "复制或写入配置" },
] as const;

const step = ref<0 | 1>(0);
const targetMode = ref<ConnectScope>("workspace");
const selectedWorkspaceId = ref("");
const transport = ref<McpTransport>("stdio");
const presetId = ref(MCP_CLIENT_PRESETS[0]?.id ?? "dsh");
const name = ref("");
const nameTouched = ref(false);
const principalId = ref("");
const editingExisting = ref(false);
const createdAt = ref("");
const profileId = ref("");
const savedProfile = ref<AgentProfile | null>(null);
const namingError = ref("");
const saveError = ref<ApiError | null>(null);
const saving = ref(false);

const info = ref<DesktopInfo | null>(null);
const infoError = ref<ApiError | null>(null);
const infoLoading = ref(false);
const mcpBin = ref("");
const mcpBinEdited = ref(false);

const copied = ref(false);
const savedPath = ref<string | null>(null);
const savingFile = ref(false);
const actionError = ref<ApiError | null>(null);

const installPreview = ref<McpConfigPreviewResult | null>(null);
const previewingInstall = ref(false);
const installing = ref(false);
const installResult = ref<McpConfigInstallResult | null>(null);
const installError = ref<ApiError | null>(null);

const httpEndpoint = ref<McpHttpEndpoint | null>(null);
const httpBusy = ref(false);
const httpError = ref<ApiError | null>(null);
const showHttpToken = ref(false);

const workspaceMode = computed(() => targetMode.value === "workspace");
const workspaceOptions = computed(() => workspace.workspaces);
const hasWorkspaces = computed(() => workspaceOptions.value.length > 0);
const preset = computed<McpClientPreset>(
  () => findMcpClientPreset(presetId.value) ?? MCP_CLIENT_PRESETS[MCP_CLIENT_PRESETS.length - 1],
);
const runtimeDir = computed(() => connection.runtimeDir.trim());
const libraryDir = computed(() => libraryPath.value.trim());
const hubDir = computed(() => workspace.hubDir.trim() || info.value?.hub_dir?.trim() || "");
const explicitRuntimeDir = computed(() =>
  needsExplicitRuntimeDir(runtimeDir.value, info.value?.default_runtime_dir)
    ? runtimeDir.value
    : "",
);
const libraryConfigInput = computed(() => ({
  mcpBin: mcpBin.value.trim(),
  libraryDir: libraryDir.value,
  runtimeDir: explicitRuntimeDir.value,
  principalId: principalId.value,
  displayName: name.value.trim() || savedProfile.value?.name || "",
  clientName: preset.value.id,
}));
const workspaceConfigInput = computed(() => ({
  mcpBin: mcpBin.value.trim(),
  workspaceId: selectedWorkspaceId.value.trim(),
  hubDir: hubDir.value,
  principalId: principalId.value,
  displayName: name.value.trim() || savedProfile.value?.name || "",
  clientName: preset.value.id,
}));
const serverKey = computed(() =>
  workspaceMode.value
    ? mcpServerKeyForProfile(selectedWorkspaceId.value, principalId.value)
    : "shiori",
);
const stdioConfig = computed(() =>
  workspaceMode.value
    ? buildWorkspaceMcpConfigDocument(workspaceConfigInput.value, serverKey.value)
    : buildMcpConfigDocument(libraryConfigInput.value, "shiori"),
);
const httpConfig = computed(() =>
  httpEndpoint.value
    ? buildMcpHttpConfigDocument(
        {
          url: httpEndpoint.value.url,
          token: httpEndpoint.value.token,
        },
        serverKey.value,
      )
    : null,
);
const configJson = computed(() =>
  transport.value === "http"
    ? (httpConfig.value?.jsonText ?? "")
    : stdioConfig.value.jsonText,
);
const currentEntry = computed<McpServerConfigEntry | null>(() => {
  if (transport.value === "http") {
    if (!httpEndpoint.value) return null;
    return buildMcpHttpServerEntry({
      url: httpEndpoint.value.url,
      token: httpEndpoint.value.token,
    });
  }
  return workspaceMode.value
    ? buildWorkspaceMcpServerEntry(workspaceConfigInput.value)
    : buildMcpServerEntry(libraryConfigInput.value);
});
const configReady = computed(() => {
  if (transport.value === "http") return httpEndpoint.value !== null;
  if (workspaceMode.value) {
    return Boolean(
      libraryConfigInput.value.mcpBin && selectedWorkspaceId.value.trim() && principalId.value,
    );
  }
  return Boolean(
    libraryConfigInput.value.mcpBin && libraryConfigInput.value.libraryDir && principalId.value,
  );
});
const installPreviewText = computed(() => {
  const preview = installPreview.value;
  if (!preview) return "";
  if (transport.value === "http" && httpEndpoint.value) {
    return maskTokenInConfig(preview.merged_text, httpEndpoint.value.token);
  }
  return preview.merged_text;
});
const workspaceLabel = computed(() => {
  const record = workspace.workspaces.find((item) => item.id === selectedWorkspaceId.value);
  if (!record) return selectedWorkspaceId.value || "未选择工作区";
  return record.name && record.name !== record.id ? `${record.name}（${record.id}）` : record.id;
});
const transportGuidance = computed(() => {
  if (transport.value === "http") {
    return workspaceMode.value
      ? `在 ${preset.value.label} 的 MCP 配置中加入下方 HTTP 服务条目，或分别填写 URL 与 Authorization 请求头。工作区模式为只读（13 个只读工具），各库权限仍由各自 Core 校验。桌面端只监听本机回环地址。`
      : `在 ${preset.value.label} 的 MCP 配置中加入下方 HTTP 服务条目，或分别填写 URL 与 Authorization 请求头。桌面端只监听本机回环地址。`;
  }
  return workspaceMode.value
    ? preset.value.guidance
    : preset.value.guidance;
});
const nextSteps = computed(() => {
  if (workspaceMode.value) {
    return transport.value === "http"
      ? [
          "保持桌面端和本地 HTTP MCP 服务运行（关闭桌面端会停止该服务）。",
          `启动或重启 ${preset.value.label} 客户端并填入上面的 URL 与 Bearer 令牌。`,
          "客户端连接后按工作区只读模式运行：只能读取工作区成员库，写工具不可用。",
          "如需修改素材，请在单库模式配置中连接对应素材库并按需授权。",
        ]
      : [
          `启动或重启 ${preset.value.label} 客户端，让它读取新配置。`,
          "客户端连接后按工作区只读模式运行：只能读取工作区成员库，写工具不可用。",
          "工作区成员库的在线状态与只读会话仍由各库 Core 独立校验。",
          "如需修改素材，请在「高级：单库配置」中连接对应素材库并按需授权。",
        ];
  }
  return transport.value === "http"
    ? [
        "保持桌面端和本地 HTTP MCP 服务运行（关闭桌面端会停止该服务）。",
        `启动或重启 ${preset.value.label} 客户端并填入上面的 URL 与 Bearer 令牌。`,
        "客户端首次请求后会以“只读”权限出现在“智能体”列表。",
        "回到“智能体”卡片，按需调整权限与允许导出的目录。",
      ]
    : [
        `启动或重启 ${preset.value.label} 客户端，让它读取新配置。`,
        "客户端首次连接后会以“只读”权限出现在“智能体”列表。",
        "回到“智能体”卡片，按需调整权限与允许导出的目录。",
      ];
});
const mcpBinMissing = computed(() => info.value?.mcp_bin_exists === false);
const configPathHint = computed(
  () =>
    preset.value.configPathHint ??
    info.value?.config_paths?.[preset.value.id] ??
    (preset.value.id === "dsh" ? info.value?.dsh_config_path : undefined),
);
const scopeNote = computed(() =>
  workspaceMode.value
    ? "工作区模式固定只读（13 个只读工具），只经各库 data 通道自动打开只读会话；不包含写工具。"
    : "单库模式为兼容配置：可连接指定素材库并按会话档位授权（stdio 不含令牌，HTTP 使用会话令牌）。",
);

function otherProfileIds(): string[] {
  const currentId = editingExisting.value ? profileId.value : "";
  return preferences.agents
    .filter((profile) => profile.id !== currentId && profile.principal_id !== currentId)
    .map((profile) => profile.id);
}

function recomputePrincipalId(): void {
  if (editingExisting.value) return;
  principalId.value = suggestPrincipalId(name.value.trim(), otherProfileIds());
}

function defaultWorkspaceId(): string {
  const active = activeWorkspace.value?.id;
  if (active) return active;
  if (selectedWorkspaceId.value.trim()) return selectedWorkspaceId.value.trim();
  return workspaceOptions.value[0]?.id ?? "";
}

watch(name, () => recomputePrincipalId());

watch(presetId, () => {
  if (nameTouched.value || editingExisting.value) return;
  name.value = suggestAgentName(
    preset.value.label,
    preferences.agents.map((profile) => profile.name),
  );
});

function resetTransient(): void {
  namingError.value = "";
  saveError.value = null;
  copied.value = false;
  savedPath.value = null;
  actionError.value = null;
  installPreview.value = null;
  installResult.value = null;
  installError.value = null;
  httpError.value = null;
  showHttpToken.value = false;
}

function initialize(): void {
  resetTransient();
  httpEndpoint.value = null;
  const profile = props.existingProfile ?? null;
  if (profile) {
    targetMode.value = profile.workspace_id ? "workspace" : "library";
    selectedWorkspaceId.value = profile.workspace_id ?? "";
    transport.value = profile.transport === "http" ? "http" : "stdio";
    presetId.value = findMcpClientPreset(profile.client_preset)?.id ?? "generic";
    name.value = profile.name;
    nameTouched.value = true;
    principalId.value = profile.principal_id;
    editingExisting.value = true;
    createdAt.value = profile.created_at;
    profileId.value = profile.id;
    savedProfile.value = profile;
    step.value = 1;
  } else {
    targetMode.value = workspace.activeWorkspaceId || hasWorkspaces.value ? "workspace" : "library";
    selectedWorkspaceId.value = defaultWorkspaceId();
    transport.value = "stdio";
    const base = MCP_CLIENT_PRESETS[0];
    presetId.value = base?.id ?? "dsh";
    nameTouched.value = false;
    const suggested = suggestAgentName(
      base?.label,
      preferences.agents.map((entry) => entry.name),
    );
    name.value = suggested;
    principalId.value = suggestPrincipalId(suggested, otherProfileIds());
    editingExisting.value = false;
    createdAt.value = "";
    profileId.value = "";
    savedProfile.value = null;
    step.value = 0;
  }
  mcpBinEdited.value = false;
  if (info.value?.mcp_bin) mcpBin.value = info.value.mcp_bin;
  if (step.value === 1 && transport.value === "http") void refreshHttpStatus();
}

async function loadDesktopInfo(): Promise<void> {
  infoError.value = null;
  if (!isDesktopAvailable()) {
    infoError.value = desktopUnavailableError(
      "当前环境不能读取桌面信息；请手动填写 MCP 程序路径，并确认已连接素材库。",
    );
    return;
  }
  infoLoading.value = true;
  try {
    const loaded = await desktopInfo();
    info.value = loaded;
    if (!mcpBinEdited.value) mcpBin.value = loaded.mcp_bin || "";
  } catch (caught) {
    infoError.value = normalizeError(caught);
  } finally {
    infoLoading.value = false;
  }
}

watch(
  () => props.open,
  (isOpen) => {
    if (!isOpen) return;
    if (!workspace.loaded) void refreshWorkspaces();
    initialize();
    void loadDesktopInfo();
  },
  { immediate: true },
);

watch(
  () => workspace.workspaces,
  () => {
    if (!props.open) return;
    if (workspaceMode.value && !selectedWorkspaceId.value.trim()) {
      selectedWorkspaceId.value = defaultWorkspaceId();
    }
  },
);

watch(selectedWorkspaceId, () => {
  if (props.open && step.value === 1) {
    httpEndpoint.value = null;
    installPreview.value = null;
    installResult.value = null;
    if (transport.value === "http") void refreshHttpStatus();
  }
});

function close(): void {
  if (saving.value || installing.value || savingFile.value || httpBusy.value) return;
  emit("close");
}

async function stopOldEndpoint(
  principal: string,
  previousDoc: AgentProfile | null | undefined,
  previousTransport: McpTransport,
): Promise<void> {
  if (!principal.trim()) return;
  if (previousTransport === "http" && previousDoc) {
    await mcpHttpStop(principal, previousDoc.workspace_id ?? null).catch(() => undefined);
  }
}

async function saveNaming(): Promise<void> {
  namingError.value = "";
  saveError.value = null;
  const trimmed = name.value.trim();
  if (!trimmed) {
    namingError.value = "请填写智能体名称。";
    return;
  }
  if (workspaceMode.value && !selectedWorkspaceId.value.trim()) {
    namingError.value = "请选择工作区，或切换到旧版单库配置。";
    return;
  }
  const current = savedProfile.value ?? props.existingProfile ?? null;
  const id = current?.id || principalId.value || suggestPrincipalId(trimmed, otherProfileIds());
  const pid = current?.principal_id || principalId.value || id;
  const profile: AgentProfile = {
    id,
    name: trimmed,
    principal_id: pid,
    client_preset: presetId.value,
    created_at: current?.created_at || createdAt.value || new Date().toISOString(),
    ...(transport.value === "http" ? { transport: "http" as const } : {}),
    ...(workspaceMode.value ? { workspace_id: selectedWorkspaceId.value.trim() } : {}),
  };
  saving.value = true;
  try {
    const previousTransport: McpTransport = current?.transport ?? "stdio";
    const scopeChanged = (current?.workspace_id ?? null) !== (profile.workspace_id ?? null);
    const transportChanged = previousTransport === "http" && transport.value !== "http";
    await upsertAgentProfile(profile);
    if (transportChanged || (previousTransport === "http" && scopeChanged)) {
      await stopOldEndpoint(pid, current, previousTransport);
      httpEndpoint.value = null;
    }
    savedProfile.value = profile;
    profileId.value = profile.id;
    principalId.value = profile.principal_id;
    createdAt.value = profile.created_at;
    editingExisting.value = true;
    nameTouched.value = true;
    name.value = profile.name;
    step.value = 1;
    notify({ kind: "success", title: current ? "已更新智能体信息" : "已保存智能体信息" });
    emit("saved", profile);
    if (transport.value === "http") void refreshHttpStatus();
  } catch (caught) {
    saveError.value = normalizeError(caught);
  } finally {
    saving.value = false;
  }
}

function endpointScopeId(): string | null {
  return workspaceMode.value ? selectedWorkspaceId.value.trim() || null : null;
}

async function refreshHttpStatus(): Promise<void> {
  if (transport.value !== "http" || !principalId.value.trim() || !isDesktopAvailable()) return;
  httpError.value = null;
  try {
    httpEndpoint.value = await mcpHttpStatus(principalId.value.trim(), endpointScopeId());
  } catch (caught) {
    httpError.value = normalizeError(caught);
  }
}

async function startHttpService(): Promise<void> {
  if (httpBusy.value) return;
  actionError.value = null;
  installError.value = null;
  installResult.value = null;
  installPreview.value = null;
  savedPath.value = null;
  if (!isDesktopAvailable()) {
    notify({ kind: "warning", title: "当前环境不能启动本地 HTTP MCP 服务，请使用桌面应用" });
    return;
  }
  if (workspaceMode.value) {
    if (!selectedWorkspaceId.value.trim()) {
      httpError.value = desktopUnavailableError("尚未选择工作区。");
      return;
    }
    if (!hasWorkspaces.value) {
      httpError.value = desktopUnavailableError("还没有工作区，请先在设置中创建。");
      return;
    }
  } else if (!runtimeDir.value) {
    httpError.value = desktopUnavailableError("尚未连接素材库。");
    return;
  }
  httpBusy.value = true;
  httpError.value = null;
  try {
    const endpoint = await mcpHttpStart({
      principalId: principalId.value.trim(),
      displayName: name.value.trim() || savedProfile.value?.name,
      clientName: preset.value.id,
      workspaceId: workspaceMode.value ? selectedWorkspaceId.value.trim() : null,
    });
    httpEndpoint.value = endpoint;
    notify({ kind: "success", title: `本地 HTTP MCP 服务已启动：${endpoint.url}` });
  } catch (caught) {
    httpEndpoint.value = null;
    httpError.value = normalizeError(caught);
    notifyError("启动本地 HTTP MCP 服务失败", caught);
  } finally {
    httpBusy.value = false;
  }
}

async function stopHttpService(): Promise<void> {
  if (httpBusy.value || !principalId.value.trim()) return;
  httpBusy.value = true;
  httpError.value = null;
  try {
    await mcpHttpStop(
      principalId.value.trim(),
      httpEndpoint.value?.workspace_id ?? endpointScopeId(),
    );
    httpEndpoint.value = null;
    installPreview.value = null;
    installResult.value = null;
    notify({ kind: "success", title: "本地 HTTP MCP 服务已停止" });
  } catch (caught) {
    httpError.value = normalizeError(caught);
    notifyError("停止本地 HTTP MCP 服务失败", caught);
  } finally {
    httpBusy.value = false;
  }
}

async function copyText(text: string, successTitle: string): Promise<void> {
  if (!text.trim()) return;
  try {
    await navigator.clipboard.writeText(text);
    notify({ kind: "success", title: successTitle });
  } catch {
    notify({ kind: "warning", title: "复制失败，请手动选中内容复制" });
  }
}

async function chooseMcpBin(): Promise<void> {
  actionError.value = null;
  if (!isDesktopAvailable()) {
    notify({ kind: "warning", title: "当前环境无法打开文件选择器，请直接填写程序路径" });
    return;
  }
  try {
    const picked = await pickFile({ title: "选择 shiori-mcp 可执行文件" });
    if (picked) {
      mcpBin.value = picked;
      mcpBinEdited.value = true;
    }
  } catch (caught) {
    actionError.value = normalizeError(caught);
  }
}

async function copyConfig(): Promise<void> {
  if (!configReady.value) return;
  actionError.value = null;
  try {
    await navigator.clipboard.writeText(configJson.value);
    copied.value = true;
    notify({ kind: "success", title: "已复制 MCP 配置" });
  } catch {
    copied.value = false;
    notify({ kind: "warning", title: "复制失败，请手动选中配置内容复制" });
  }
}

async function saveConfigFile(): Promise<void> {
  if (!configReady.value) return;
  actionError.value = null;
  savedPath.value = null;
  if (!isDesktopAvailable()) {
    notify({ kind: "warning", title: "当前环境无法保存本地文件，请手动复制配置" });
    return;
  }
  savingFile.value = true;
  try {
    const suffix = workspaceMode.value
      ? `ws-${selectedWorkspaceId.value || "workspace"}`
      : principalId.value || "agent";
    const path = await saveTextFile({
      defaultName:
        transport.value === "http"
          ? `shiori-mcp-http-${suffix}.json`
          : `shiori-mcp-${suffix}.json`,
      contents: configJson.value,
      extensions: ["json"],
    });
    if (path) {
      savedPath.value = path;
      notify({ kind: "success", title: `已保存配置到 ${path}` });
    }
  } catch (caught) {
    actionError.value = normalizeError(caught);
    notifyError("保存配置失败", caught);
  } finally {
    savingFile.value = false;
  }
}

async function chooseInstallTarget(): Promise<void> {
  if (!configReady.value || !preset.value.supportsJsonMerge || installing.value || previewingInstall.value) return;
  actionError.value = null;
  installError.value = null;
  installResult.value = null;
  if (!isDesktopAvailable()) {
    notify({ kind: "warning", title: "当前环境无法打开文件选择器，请在桌面应用中使用" });
    return;
  }
  previewingInstall.value = true;
  try {
    const path = await pickMcpConfigTarget({ title: "选择客户端的 MCP 配置文件" });
    if (!path) return;
    const entry = currentEntry.value;
    if (!entry) return;
    installPreview.value = await mcpConfigPreview({
      configPath: path,
      entry,
      serverKey: serverKey.value,
    });
  } catch (caught) {
    actionError.value = normalizeError(caught);
  } finally {
    previewingInstall.value = false;
  }
}

async function installConfirmed(): Promise<void> {
  const preview = installPreview.value;
  if (!preview || installing.value) return;
  installing.value = true;
  installError.value = null;
  actionError.value = null;
  const entry = currentEntry.value;
  if (!entry) {
    installing.value = false;
    return;
  }
  try {
    const result = await mcpConfigInstall({
      configPath: preview.config_path,
      entry,
      serverKey: serverKey.value,
    });
    installResult.value = result;
    installPreview.value = null;
    notify({ kind: "success", title: `已写入配置文件 ${result.config_path}` });
  } catch (caught) {
    installError.value = normalizeError(caught);
    notifyError("写入配置文件失败", caught);
  } finally {
    installing.value = false;
  }
}
</script>

<template>
  <dialog class="modal" :class="{ 'modal-open': open }">
    <div class="modal-box max-h-[90vh] max-w-2xl overflow-y-auto">
      <div class="flex items-start justify-between gap-2">
        <div class="min-w-0 flex-1">
          <h3 class="text-lg font-semibold">{{ existingProfile ? "连接配置" : "连接 AI" }}</h3>
          <p class="mt-1 text-xs text-base-content/60">
            生成 MCP 客户端配置：推荐工作区只读模式（跨库读取、固定 13 个只读工具）；单库模式保留为高级兼容。stdio 通过本机程序连接；HTTP 由桌面启动本地回环服务并向客户端提供 URL 与令牌。
          </p>
        </div>
        <button
          type="button"
          class="btn btn-ghost btn-xs shrink-0"
          :disabled="saving || installing || savingFile || httpBusy"
          @click="close"
        >
          关闭
        </button>
      </div>

      <div class="mt-3">
        <StepIndicator :steps="STEPS" :current="step" />
      </div>

      <template v-if="step === 0">
        <div class="mt-4 flex flex-col gap-3">
          <div>
            <div class="mb-1 text-xs font-medium text-base-content/70">连接范围</div>
            <div class="grid gap-2 sm:grid-cols-2">
              <button
                type="button"
                class="btn h-auto min-h-0 flex-col items-start gap-1 p-3 text-left whitespace-normal"
                :class="targetMode === 'workspace' ? 'btn-primary' : 'btn-outline'"
                :aria-pressed="targetMode === 'workspace'"
                :disabled="!hasWorkspaces"
                @click="targetMode = 'workspace'; selectedWorkspaceId = defaultWorkspaceId()"
              >
                <span class="text-sm font-semibold">工作区（推荐，只读）</span>
                <span class="text-xs font-normal opacity-80">
                  只读访问工作区成员库；stdio 使用 SHIORI_WORKSPACE 与 SHIORI_HUB_DIR，不含令牌。
                </span>
              </button>
              <button
                type="button"
                class="btn h-auto min-h-0 flex-col items-start gap-1 p-3 text-left whitespace-normal"
                :class="targetMode === 'library' ? 'btn-primary' : 'btn-outline'"
                :aria-pressed="targetMode === 'library'"
                @click="targetMode = 'library'"
              >
                <span class="text-sm font-semibold">单库（高级兼容）</span>
                <span class="text-xs font-normal opacity-80">
                  连接当前活动的单个素材库，可按会话档位授权写操作。
                </span>
              </button>
            </div>
            <p class="mt-1 text-[11px] text-base-content/60">{{ scopeNote }}</p>
            <div v-if="workspaceMode && !hasWorkspaces" class="mt-1 text-xs text-warning">
              尚未注册可用工作区；请先在「设置 &gt; 工作区与库」中创建工作区，或改用单库兼容模式。
            </div>
            <label v-if="workspaceMode && hasWorkspaces" class="form-control mt-2">
              <span class="mb-1 text-xs text-base-content/60">目标工作区</span>
              <select v-model="selectedWorkspaceId" class="select select-sm w-full">
                <option v-for="item in workspaceOptions" :key="item.id" :value="item.id">
                  {{ item.name && item.name !== item.id ? `${item.name}（${item.id}）` : item.id }}
                </option>
              </select>
            </label>
            <div v-if="workspaceMode" class="mt-1 text-[11px] text-base-content/60">
              Hub 状态目录：<span class="break-all font-mono">{{ hubDir || "（使用默认目录）" }}</span>
            </div>
          </div>

          <div>
            <div class="mb-1 text-xs font-medium text-base-content/70">连接方式</div>
            <div class="grid gap-2 sm:grid-cols-2">
              <button
                type="button"
                class="btn h-auto min-h-0 flex-col items-start gap-1 p-3 text-left whitespace-normal"
                :class="transport === 'stdio' ? 'btn-primary' : 'btn-outline'"
                :aria-pressed="transport === 'stdio'"
                @click="transport = 'stdio'"
              >
                <span class="text-sm font-semibold">本地 stdio（推荐）</span>
                <span class="text-xs font-normal opacity-80">
                  客户端直接启动 shiori-mcp 子进程，无需管理端口和令牌。
                </span>
              </button>
              <button
                type="button"
                class="btn h-auto min-h-0 flex-col items-start gap-1 p-3 text-left whitespace-normal"
                :class="transport === 'http' ? 'btn-primary' : 'btn-outline'"
                :aria-pressed="transport === 'http'"
                @click="transport = 'http'"
              >
                <span class="text-sm font-semibold">回环 HTTP</span>
                <span class="text-xs font-normal opacity-80">
                  由桌面启动本机 127.0.0.1 的鉴权 MCP 服务，适合只支持 HTTP 的客户端。
                </span>
              </button>
            </div>
          </div>

          <div>
            <div class="mb-1 text-xs font-medium text-base-content/70">选择客户端</div>
            <div class="grid gap-2 sm:grid-cols-2">
              <button
                v-for="option in MCP_CLIENT_PRESETS"
                :key="option.id"
                type="button"
                class="btn h-auto min-h-0 flex-col items-start gap-1 p-3 text-left whitespace-normal"
                :class="presetId === option.id ? 'btn-primary' : 'btn-outline'"
                :aria-pressed="presetId === option.id"
                @click="presetId = option.id"
              >
                <span class="text-sm font-semibold">{{ option.label }}</span>
                <span class="text-xs font-normal opacity-80">{{ option.description }}</span>
              </button>
            </div>
          </div>

          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">智能体名称（必填）</span>
            <input
              v-model="name"
              class="input input-sm w-full"
              maxlength="64"
              placeholder="例如：素材整理助手"
              @input="nameTouched = true"
            />
            <span v-if="namingError" class="mt-1 text-xs text-error">{{ namingError }}</span>
          </label>

          <div class="rounded-box border border-base-300 bg-base-200/60 p-2 text-xs">
            <span class="text-base-content/60">内部标识：</span>
            <span class="break-all font-mono">{{ principalId || "（由名称生成）" }}</span>
            <span class="ml-1 text-base-content/50">保存后固定，用于把客户端的连接归到这张卡片。</span>
            <div class="mt-1 text-base-content/60">
              绑定范围：{{ workspaceMode ? `工作区 ${workspaceLabel}` : `单库 ${libraryDir || "（当前活动素材库）"}` }}
            </div>
          </div>

          <ErrorNotice v-if="saveError" :error="saveError" title="保存智能体信息失败" compact />

          <div class="modal-action mt-2">
            <button type="button" class="btn btn-ghost btn-sm" :disabled="saving" @click="close">取消</button>
            <button type="button" class="btn btn-primary btn-sm" :disabled="saving" @click="saveNaming">
              <span v-if="saving" class="loading loading-spinner loading-xs"></span>
              {{ editingExisting ? "保存并返回配置" : "下一步：配置客户端" }}
            </button>
          </div>
        </div>
      </template>

      <template v-else>
        <div class="mt-4 flex flex-col gap-3">
          <div class="flex flex-wrap items-center gap-2 text-sm">
            <span class="font-medium">{{ name || savedProfile?.name }}</span>
            <span class="badge badge-ghost badge-sm">{{ preset.label }}</span>
            <span class="badge badge-outline badge-sm">{{ transport === "http" ? "HTTP" : "stdio" }}</span>
            <Badge :text="workspaceMode ? '工作区只读' : '单库兼容'" :tone="workspaceMode ? 'success' : 'ghost'" />
            <span class="font-mono text-[11px] text-base-content/50">{{ principalId }}</span>
          </div>

          <template v-if="transport === 'stdio'">
            <div v-if="workspaceMode" class="rounded-box border border-base-300 p-2 text-xs">
              <div>
                <span class="text-base-content/60">工作区：</span>
                <span class="font-mono">{{ selectedWorkspaceId || "未选择" }}</span>
              </div>
              <div class="mt-0.5">
                <span class="text-base-content/60">Hub 状态目录：</span>
                <span class="break-all font-mono">{{ hubDir || "（使用默认 Hub 目录，仅写入 SHIORI_WORKSPACE）" }}</span>
              </div>
              <div class="mt-1 text-base-content/60">
                配置不含素材库目录与任何会话令牌；mcpServers 键：<span class="font-mono">{{ serverKey }}</span>
              </div>
            </div>
            <div v-else class="rounded-box border border-base-300 p-2 text-xs">
              <span class="text-base-content/60">素材库目录：</span>
              <span v-if="libraryDir" class="break-all font-mono">{{ libraryDir }}</span>
              <span v-else class="text-warning">尚未连接素材库</span>
            </div>

            <div v-if="infoLoading" class="flex items-center gap-2 text-xs text-base-content/60">
              <span class="loading loading-spinner loading-xs"></span>
              正在检查本机 MCP 程序路径…
            </div>
            <ErrorNotice v-if="infoError" :error="infoError" title="无法读取本机桌面信息" compact />

            <div v-if="mcpBinMissing" class="alert alert-warning alert-soft text-xs">
              <div class="flex min-w-0 flex-col gap-2">
                <div>没有在桌面程序同目录找到 shiori-mcp；请手动选择或填写 shiori-mcp 程序路径，否则客户端无法启动。</div>
                <div class="flex flex-wrap items-center gap-2">
                  <input
                    v-model="mcpBin"
                    class="input input-xs min-w-48 flex-1 font-mono"
                    placeholder="shiori-mcp 可执行文件路径"
                    @input="mcpBinEdited = true"
                  />
                  <button type="button" class="btn btn-xs" @click="chooseMcpBin">选择程序…</button>
                </div>
              </div>
            </div>
            <details v-else class="rounded-box border border-base-300 px-3 py-2 text-xs">
              <summary class="cursor-pointer select-none text-base-content/70">
                技术：MCP 程序路径
                <span v-if="mcpBin" class="ml-1 font-mono text-[11px] text-base-content/50">{{ mcpBin }}</span>
              </summary>
              <div class="mt-2 flex flex-wrap items-center gap-2">
                <input
                  v-model="mcpBin"
                  class="input input-xs min-w-48 flex-1 font-mono"
                  placeholder="shiori-mcp 可执行文件路径"
                  @input="mcpBinEdited = true"
                />
                <button type="button" class="btn btn-xs" @click="chooseMcpBin">选择程序…</button>
              </div>
            </details>

            <div v-if="configPathHint" class="text-xs text-base-content/60">
              参考配置路径：<span class="break-all font-mono">{{ configPathHint }}</span>
            </div>
          </template>

          <template v-else>
            <div class="rounded-box border border-base-300 bg-base-200/50 p-3 text-xs text-base-content/75">
              <div class="mb-1 text-sm font-medium text-base-content">本地 HTTP MCP 服务</div>
              <p v-if="workspaceMode">
                桌面端会启动独立的 <code class="rounded bg-base-100 px-1">shiori-mcp http --workspace</code>
                进程，仅监听本机回环地址，并使用独立的进程级 Bearer 令牌；工作区模式固定只读（13 个只读工具），各成员库仍由各自 Core 校验权限与生命周期。服务按（工作区、主体）独立管理，不会与其他工作区端点串扰。
              </p>
              <p v-else>
                桌面端会启动独立的 <code class="rounded bg-base-100 px-1">shiori-mcp http</code>
                进程，仅监听本机回环地址，并自动以只读会话生成 Bearer 令牌。服务会一直运行到手动停止、删除/撤销该智能体或关闭桌面端。
              </p>
              <p class="mt-1 text-warning">
                配置包含{{ workspaceMode ? "进程级 Bearer 令牌" : "会话令牌" }}，请只保存到受保护的位置，不要提交到仓库或分享到聊天；重新启动服务后端口或令牌可能变化，需要更新客户端配置。
              </p>
            </div>

            <div v-if="httpError" class="flex flex-col gap-1">
              <ErrorNotice :error="httpError" title="本地 HTTP MCP 服务" compact />
              <button type="button" class="btn btn-ghost btn-xs self-start" @click="refreshHttpStatus">
                刷新服务状态
              </button>
            </div>

            <div
              v-if="httpEndpoint"
              class="flex flex-col gap-2 rounded-box border border-success/40 bg-success/5 p-3 text-xs"
            >
              <div class="flex flex-wrap items-center gap-2">
                <Badge text="运行中" tone="success" />
                <span class="text-base-content/60">PID {{ httpEndpoint.pid }}</span>
              </div>
              <label class="form-control">
                <span class="mb-1 text-base-content/60">MCP 服务地址（POST）</span>
                <div class="flex flex-wrap items-center gap-2">
                  <input
                    :value="httpEndpoint.url"
                    readonly
                    class="input input-xs min-w-48 flex-1 font-mono"
                  />
                  <button
                    type="button"
                    class="btn btn-xs"
                    @click="copyText(httpEndpoint.url, '已复制 HTTP 服务地址')"
                  >
                    复制 URL
                  </button>
                </div>
              </label>
              <label class="form-control">
                <span class="mb-1 text-base-content/60">Bearer 令牌</span>
                <div class="flex flex-wrap items-center gap-2">
                  <input
                    :value="httpEndpoint.token"
                    :type="showHttpToken ? 'text' : 'password'"
                    readonly
                    autocomplete="off"
                    class="input input-xs min-w-48 flex-1 font-mono"
                  />
                  <button type="button" class="btn btn-xs" @click="showHttpToken = !showHttpToken">
                    {{ showHttpToken ? "隐藏" : "显示" }}
                  </button>
                  <button
                    type="button"
                    class="btn btn-xs"
                    @click="copyText(httpEndpoint.token, '已复制 HTTP 会话令牌')"
                  >
                    复制令牌
                  </button>
                </div>
              </label>
              <div class="flex flex-wrap items-center gap-2">
                <button type="button" class="btn btn-xs" :disabled="httpBusy" @click="refreshHttpStatus">
                  刷新状态
                </button>
                <button
                  type="button"
                  class="btn btn-outline btn-error btn-xs"
                  :disabled="httpBusy"
                  @click="stopHttpService"
                >
                  <span v-if="httpBusy" class="loading loading-spinner loading-xs"></span>
                  停止 HTTP 服务
                </button>
              </div>
            </div>
            <div v-else class="flex flex-col gap-2 rounded-box border border-base-300 p-3 text-xs">
              <div class="text-base-content/70">本地 HTTP 服务尚未启动。</div>
              <div class="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  class="btn btn-primary btn-sm"
                  :disabled="httpBusy || !isDesktopAvailable() || (workspaceMode ? !selectedWorkspaceId : !runtimeDir)"
                  @click="startHttpService"
                >
                  <span v-if="httpBusy" class="loading loading-spinner loading-xs"></span>
                  {{ httpBusy ? "正在启动…" : "启动本地 HTTP 服务" }}
                </button>
                <span v-if="!isDesktopAvailable()" class="text-warning">请在桌面应用中使用</span>
                <span v-else-if="workspaceMode && !selectedWorkspaceId" class="text-warning">尚未选择工作区</span>
                <span v-else-if="!workspaceMode && !runtimeDir" class="text-warning">尚未连接素材库</span>
              </div>
            </div>
          </template>

          <div class="rounded-box bg-base-200 p-3 text-sm text-base-content/80">{{ transportGuidance }}</div>

          <template v-if="transport === 'stdio' || configReady">
            <div>
              <div class="mb-1 flex flex-wrap items-center justify-between gap-1 text-xs text-base-content/60">
                <span>生成的配置（mcpServers JSON · 键 <span class="font-mono">{{ serverKey }}</span>）</span>
                <span>{{ transport === "http" ? "包含令牌" : "不含任何令牌" }}</span>
              </div>
              <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-box bg-base-200 p-3 font-mono text-xs">{{ configJson }}</pre>
            </div>
          </template>

          <div
            v-if="!configReady"
            class="alert alert-warning alert-soft text-xs"
          >
            {{
              transport === "http"
                ? "请先启动本地 HTTP 服务，再复制或写入配置。"
                : workspaceMode
                  ? "请先选择工作区并补全 MCP 程序路径，再复制或写入配置。"
                  : "请先连接素材库并补全 MCP 程序路径，再复制或写入配置。"
            }}
          </div>

          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="!configReady"
              @click="copyConfig"
            >
              {{ copied ? "已复制" : "复制配置" }}
            </button>
            <button
              type="button"
              class="btn btn-sm"
              :disabled="!configReady || savingFile"
              @click="saveConfigFile"
            >
              <span v-if="savingFile" class="loading loading-spinner loading-xs"></span>
              保存为文件…
            </button>
            <button
              v-if="preset.supportsJsonMerge"
              type="button"
              class="btn btn-sm"
              :disabled="!configReady || installing || previewingInstall"
              @click="chooseInstallTarget"
            >
              <span v-if="previewingInstall || installing" class="loading loading-spinner loading-xs"></span>
              {{ previewingInstall ? "正在读取配置…" : "写入已有配置文件…" }}
            </button>
          </div>

          <div
            v-if="installPreview"
            class="flex flex-col gap-2 rounded-box border border-warning/50 bg-warning/5 p-3 text-xs"
          >
            <div class="text-sm font-medium">
              {{ installPreview.changed ? "确认写入配置文件" : "配置已是最新" }}
            </div>
            <div class="break-all font-mono text-base-content/70">{{ installPreview.config_path }}</div>
            <div class="text-base-content/70">
              {{
                installPreview.created
                  ? `将新建配置文件，写入 mcpServers.${serverKey}。`
                  : installPreview.changed
                    ? `只会合并 mcpServers.${serverKey}，其他配置与服务器条目保持不变；写入前会自动备份原文件。`
                    : "现有配置已包含相同条目，无需写入。"
              }}
            </div>
            <div v-if="workspaceMode" class="text-base-content/60">
              使用工作区/智能体唯一键 <span class="font-mono">{{ serverKey }}</span> 写入，不会覆盖已有
              <span class="font-mono">shiori</span> 单库条目。
            </div>
            <div v-if="installPreview.changed" class="max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-box bg-base-200 p-2 font-mono">
              {{ installPreviewText }}
            </div>
            <div v-if="installPreview.changed && transport === 'http'" class="text-base-content/60">
              预览中已隐藏令牌；确认写入时配置文件会包含完整令牌。
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <button
                type="button"
                class="btn btn-primary btn-xs"
                :disabled="!installPreview.changed || installing"
                @click="installConfirmed"
              >
                <span v-if="installing" class="loading loading-spinner loading-xs"></span>
                确认写入
              </button>
              <button
                type="button"
                class="btn btn-ghost btn-xs"
                :disabled="installing"
                @click="installPreview = null"
              >
                取消
              </button>
            </div>
          </div>

          <div v-if="savedPath" class="alert alert-success alert-soft text-xs">
            <span class="break-all">配置已保存到：<span class="font-mono">{{ savedPath }}</span></span>
          </div>
          <ErrorNotice v-if="actionError" :error="actionError" title="操作失败" compact />
          <ErrorNotice v-if="installError" :error="installError" title="写入配置文件失败" compact />
          <div v-if="installResult" class="alert alert-success alert-soft text-xs">
            <div class="flex min-w-0 flex-col gap-1">
              <div>
                已写入：<span class="break-all font-mono">{{ installResult.config_path }}</span>
              </div>
              <div>
                {{ installResult.created ? "已新建配置文件" : installResult.changed ? "已更新配置" : "配置已是最新，无需改动" }}
                <template v-if="installResult.backup_path">
                  · 原文件备份：<span class="break-all font-mono">{{ installResult.backup_path }}</span>
                </template>
              </div>
            </div>
          </div>

          <div class="rounded-box border border-base-300 bg-base-100 p-3 text-xs text-base-content/70">
            <div class="mb-1 text-sm font-medium text-base-content">接下来</div>
            <ol class="list-decimal space-y-0.5 pl-4">
              <li v-for="stepText in nextSteps" :key="stepText">{{ stepText }}</li>
            </ol>
          </div>

          <div class="modal-action mt-2">
            <button
              type="button"
              class="btn btn-ghost btn-sm"
              :disabled="installing || httpBusy"
              @click="step = 0"
            >
              上一步
            </button>
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="saving || installing || httpBusy"
              @click="close"
            >
              完成
            </button>
          </div>
        </div>
      </template>
    </div>
    <div class="modal-backdrop" @click="close"></div>
  </dialog>
</template>
