<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/Badge.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import EmptyState from "../components/EmptyState.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import JsonDetails from "../components/JsonDetails.vue";
import AgentConnectDialog from "../components/agents/AgentConnectDialog.vue";
import ManualSessionIssue from "../components/agents/ManualSessionIssue.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { mcpHttpStop } from "../core/desktop.ts";
import {
  createProfileForPrincipal,
  groupAgentSessions,
  type AgentGroupStatus,
  type AgentSessionGroup,
} from "../core/agents.ts";
import { formatBytes, formatTime, shortId } from "../core/format.ts";
import {
  AGENT_GROUP_STATUS_LABELS,
  PRINCIPAL_KIND_LABELS,
  SESSION_STATUS_LABELS,
  TIER_DESCRIPTIONS,
  TIER_LABELS,
  label,
} from "../core/labels.ts";
import { MCP_CLIENT_PRESETS, findMcpClientPreset } from "../core/mcpConfig.ts";
import { newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type {
  AgentProfile,
  ApiError,
  CapabilityTier,
  OutputRootInfo,
  PrincipalRef,
  SessionInfo,
  SessionStatus,
} from "../core/types.ts";
import { events } from "../stores/events.ts";
import { AGENTS_TABS, navigation, openAgents, openSettings } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";
import { loadOutputRoots, outputRoots } from "../stores/outputRoots.ts";
import { preferences, removeAgentProfile, upsertAgentProfile } from "../stores/preferences.ts";
import ActivityView from "./ActivityView.vue";

const TIERS: readonly CapabilityTier[] = ["read_only", "metadata_write", "full_content_write"];
const TTL_OPTIONS = [
  { value: "3600", text: "1 小时" },
  { value: "86400", text: "1 天" },
  { value: "604800", text: "7 天" },
  { value: "2592000", text: "30 天" },
  { value: "0", text: "永久有效" },
];
const TIER_TONE: Record<CapabilityTier, "ghost" | "info" | "warning"> = {
  read_only: "ghost",
  metadata_write: "info",
  full_content_write: "warning",
};
const STATUS_TONE: Record<SessionStatus, "success" | "warning" | "error"> = {
  active: "success",
  expired: "warning",
  revoked: "error",
};
const GROUP_STATUS_TONE: Record<AgentGroupStatus, "ghost" | "success" | "neutral" | "warning"> = {
  waiting: "ghost",
  connected: "success",
  inactive: "neutral",
  unnamed: "warning",
};

const sessions = ref<SessionInfo[]>([]);
const loader = useLoader();
const busyGroups = reactive(new Set<string>());
const cardErrors = reactive<Record<string, ApiError>>({});
const refreshTtl = reactive<Record<string, string>>({});
const tierChoice = reactive<Record<string, CapabilityTier>>({});
const busySessionId = ref<string | null>(null);

const connectOpen = ref(false);
const connectProfile = ref<AgentProfile | null>(null);

const namingGroup = ref<AgentSessionGroup | null>(null);
const namingText = ref("");
const namingInvalid = ref(false);
const namingBusy = ref(false);

const revokeGroupTarget = ref<AgentSessionGroup | null>(null);
const deleteTarget = ref<AgentSessionGroup | null>(null);
const pendingTierConfirm = ref<{ groupKey: string; tier: CapabilityTier } | null>(null);
const sessionRevokeTarget = ref<{ groupKey: string; session: SessionInfo } | null>(null);

const groups = computed(() => groupAgentSessions(sessions.value, preferences.agents));
const visibleGroups = computed(() =>
  groups.value.filter((group) => group.matched || group.active_count > 0),
);
const visibleSessionCount = computed(() =>
  visibleGroups.value.reduce((count, group) => count + group.sessions.length, 0),
);
const deleteTitle = computed(() => (deleteTarget.value?.profile ? "删除智能体" : "删除连接"));
const deleteMessage = computed(() => {
  const group = deleteTarget.value;
  if (!group) return "";
  if (group.profile) {
    return `确定删除智能体「${displayName(group)}」吗？将移除本机保存的智能体档案，并撤销其当前所有有效连接与权限；已保存的素材不受影响。如果 AI 客户端仍保留 MCP 配置并再次调用，它会以“未命名连接（只读）”重新出现；要彻底断开，请在客户端中移除对应配置。`;
  }
  return "确定删除这个未命名连接吗？将撤销它的所有有效会话；如果 AI 客户端仍保留 MCP 配置并再次调用，它会重新以只读方式连接。";
});

const tierConfirmGroup = computed<AgentSessionGroup | null>(() => {
  const pending = pendingTierConfirm.value;
  if (!pending) return null;
  return groups.value.find((group) => group.key === pending.groupKey) ?? null;
});

const tierConfirmMessage = computed(() => {
  const group = tierConfirmGroup.value;
  if (!group) return "";
  return `「${displayName(group)}」将获得内容写入权限：可移动、替换、删除或恢复素材、修改帧结构，并可导出到已授权的导出目录。确定授予该智能体的 ${group.active_count} 个有效连接此权限吗？`;
});

function syncSessionControls(list: readonly SessionInfo[]): void {
  for (const session of list) {
    tierChoice[session.session_id] = session.tier;
    refreshTtl[session.session_id] = session.never_expires ? "0" : "86400";
  }
}

async function load(): Promise<void> {
  const result = await loader.run(() => api.adminSessionList({ include_revoked: true }));
  if (!result) return;
  sessions.value = result.sessions;
  syncSessionControls(result.sessions);
}

onMounted(() => {
  void load();
  void loadOutputRoots(true);
});

watch(
  () => events.sessions,
  () => void load(),
);
watch(
  () => events.outputRoots,
  () => {
    void loadOutputRoots(true);
    void load();
  },
);

function displayName(group: AgentSessionGroup): string {
  if (group.matched) return group.display_name;
  if (group.display_name && group.display_name !== group.principal_id) return group.display_name;
  return "未命名连接";
}

function adapterLabel(adapter: string | undefined): string {
  if (!adapter) return "未知客户端";
  if (adapter === "mcp") return "MCP 客户端";
  if (adapter === "cli") return "命令行工具";
  if (adapter === "ui") return "桌面界面";
  return adapter;
}

function clientLabel(group: AgentSessionGroup): string {
  const transportSuffix = group.profile?.transport === "http" ? " · HTTP" : "";
  const preset = group.profile?.client_preset
    ? findMcpClientPreset(group.profile.client_preset)
    : undefined;
  if (preset) return `${preset.label}${transportSuffix}`;
  const clientName = group.client_name?.trim();
  if (clientName) {
    const matched = findMcpClientPreset(clientName.toLowerCase());
    return `${matched?.label ?? clientName}${transportSuffix}`;
  }
  return `${adapterLabel(group.adapter)}${transportSuffix}`;
}

function lastUsedText(group: AgentSessionGroup): string {
  if (group.last_used_at) return `最近使用 ${formatTime(group.last_used_at)}`;
  if (group.status === "waiting") return "等待客户端首次连接";
  return "暂无使用记录";
}

function currentTier(group: AgentSessionGroup): CapabilityTier {
  return group.effective_tier ?? "read_only";
}

function hasMixedTiers(group: AgentSessionGroup): boolean {
  return new Set(group.active_sessions.map((session) => session.tier)).size > 1;
}

function tierDisabled(group: AgentSessionGroup): boolean {
  return busyGroups.has(group.key) || group.active_count === 0;
}

function groupHasRoot(group: AgentSessionGroup, rootId: string): boolean {
  return group.output_root_ids.includes(rootId);
}

function unknownRootIds(group: AgentSessionGroup): string[] {
  const known = new Set(outputRoots.items.map((root) => root.root_id));
  return group.output_root_ids.filter((rootId) => !known.has(rootId));
}

function activeSessions(group: AgentSessionGroup): SessionInfo[] {
  return group.sessions.filter((session) => session.status === "active");
}

function quotaText(quota: SessionInfo["quota"]): string {
  const parts: string[] = [];
  if (quota.max_requests_per_minute !== undefined) parts.push(`${quota.max_requests_per_minute}/分钟`);
  if (quota.max_requests_per_day !== undefined) parts.push(`${quota.max_requests_per_day}/天`);
  if (quota.max_batch_size !== undefined) parts.push(`批量 ≤${quota.max_batch_size}`);
  if (quota.max_content_bytes !== undefined) parts.push(`内容 ≤${formatBytes(quota.max_content_bytes)}`);
  return parts.length > 0 ? parts.join(" · ") : "不限";
}

function openConnect(): void {
  connectProfile.value = null;
  connectOpen.value = true;
}

function openConnectConfig(group: AgentSessionGroup): void {
  if (!group.profile) return;
  connectProfile.value = group.profile;
  connectOpen.value = true;
}

function closeConnect(): void {
  connectOpen.value = false;
}

function onProfileSaved(): void {
  void load();
}

function onManualIssued(): void {
  void load();
}

function openNaming(group: AgentSessionGroup): void {
  namingGroup.value = group;
  namingText.value =
    group.display_name && group.display_name !== group.principal_id && group.display_name !== "未命名连接"
      ? group.display_name
      : "";
  namingInvalid.value = false;
}

async function saveNaming(): Promise<void> {
  const group = namingGroup.value;
  if (!group) return;
  const trimmed = namingText.value.trim();
  if (!trimmed) {
    namingInvalid.value = true;
    return;
  }
  namingInvalid.value = false;
  const session = group.latest_session ?? group.sessions[0];
  const principal: PrincipalRef =
    session?.principal ?? {
      kind: group.principal_kind,
      id: group.principal_id,
      display_name: group.display_name,
    };
  const preset = MCP_CLIENT_PRESETS.find(
    (item) => item.id === (group.client_name ?? "").trim().toLowerCase(),
  );
  const profile = createProfileForPrincipal(principal, preferences.agents, {
    name: trimmed,
    clientPreset: preset?.id ?? "generic",
  });
  namingBusy.value = true;
  try {
    await upsertAgentProfile(profile);
    notify({ kind: "success", title: `已为连接保存名称「${trimmed}」` });
    namingGroup.value = null;
    await load();
  } catch (caught) {
    notifyError("保存名称失败", caught);
  } finally {
    namingBusy.value = false;
  }
}

function requestTierChange(group: AgentSessionGroup, tier: CapabilityTier): void {
  if (tierDisabled(group)) return;
  if (!hasMixedTiers(group) && currentTier(group) === tier) return;
  if (tier === "full_content_write") {
    pendingTierConfirm.value = { groupKey: group.key, tier };
    return;
  }
  void applyGroupTier(group, tier);
}

async function applyGroupTier(group: AgentSessionGroup, tier: CapabilityTier): Promise<void> {
  if (busyGroups.has(group.key) || group.active_count === 0) return;
  const active = [...group.active_sessions];
  busyGroups.add(group.key);
  delete cardErrors[group.key];
  let succeeded = 0;
  let firstError: unknown = null;
  try {
    for (const session of active) {
      try {
        await api.adminSessionSetTier(
          { session_id: session.session_id, tier },
          newIdempotencyKey("admin.session.set_tier"),
        );
        succeeded += 1;
      } catch (caught) {
        if (firstError === null) firstError = caught;
      }
    }
    if (firstError === null) {
      notify({
        kind: "success",
        title: `已将「${displayName(group)}」的 ${active.length} 个有效连接设为「${label(TIER_LABELS, tier)}」`,
      });
    } else {
      cardErrors[group.key] = normalizeError(firstError);
      notifyError(
        succeeded > 0
          ? `部分连接权限未更新（成功 ${succeeded}/${active.length}）`
          : "调整权限失败",
        firstError,
      );
    }
    await load();
  } finally {
    busyGroups.delete(group.key);
  }
}

function confirmFullTier(): void {
  const pending = pendingTierConfirm.value;
  pendingTierConfirm.value = null;
  if (!pending) return;
  const group = groups.value.find((item) => item.key === pending.groupKey);
  if (group) void applyGroupTier(group, pending.tier);
}

async function onRootToggle(
  group: AgentSessionGroup,
  root: OutputRootInfo,
  event: Event,
): Promise<void> {
  const input = event.target as HTMLInputElement;
  const granted = input.checked;
  if (busyGroups.has(group.key) || group.active_count === 0) {
    input.checked = !granted;
    return;
  }
  const active = [...group.active_sessions];
  busyGroups.add(group.key);
  delete cardErrors[group.key];
  let succeeded = 0;
  let firstError: unknown = null;
  try {
    for (const session of active) {
      try {
        if (granted) {
          await api.adminOutputRootGrant(
            { session_id: session.session_id, root_id: root.root_id },
            newIdempotencyKey("admin.output_root.grant"),
          );
        } else {
          await api.adminOutputRootRevoke(
            { session_id: session.session_id, root_id: root.root_id },
            newIdempotencyKey("admin.output_root.revoke"),
          );
        }
        succeeded += 1;
      } catch (caught) {
        if (firstError === null) firstError = caught;
      }
    }
    const rootLabel = root.label?.trim() || shortId(root.root_id);
    if (firstError !== null) {
      cardErrors[group.key] = normalizeError(firstError);
      notifyError(
        succeeded > 0
          ? `部分连接导出授权未更新（成功 ${succeeded}/${active.length}）`
          : granted
            ? "授予导出目录失败"
            : "撤销导出授权失败",
        firstError,
      );
    } else {
      notify({
        kind: "success",
        title: granted
          ? `已允许「${displayName(group)}」导出到「${rootLabel}」`
          : `已取消「${displayName(group)}」导出到「${rootLabel}」`,
      });
    }
    await load();
  } finally {
    const latest = groups.value.find((item) => item.key === group.key);
    input.checked = latest?.output_root_ids.includes(root.root_id) ?? false;
    busyGroups.delete(group.key);
  }
}

async function revokeGroup(group: AgentSessionGroup): Promise<void> {
  const targets = activeSessions(group);
  if (targets.length === 0 || busyGroups.has(group.key)) return;
  busyGroups.add(group.key);
  delete cardErrors[group.key];
  let succeeded = 0;
  let firstError: unknown = null;
  try {
    if (group.profile?.transport === "http") {
      await mcpHttpStop(group.principal_id).catch(() => undefined);
    }
    for (const session of targets) {
      try {
        await api.adminSessionRevoke(
          { session_id: session.session_id },
          newIdempotencyKey("admin.session.revoke"),
        );
        succeeded += 1;
      } catch (caught) {
        if (firstError === null) firstError = caught;
      }
    }
    if (firstError !== null) {
      cardErrors[group.key] = normalizeError(firstError);
      notifyError(
        succeeded > 0
          ? `部分连接未撤销（已撤销 ${succeeded}/${targets.length}）`
          : "撤销连接失败",
        firstError,
      );
    } else {
      notify({
        kind: "success",
        title: `已撤销「${displayName(group)}」的 ${targets.length} 个连接；下一次 AI 调用会自动以只读重新连接`,
      });
    }
    await load();
  } finally {
    busyGroups.delete(group.key);
  }
}

async function confirmRevokeGroup(): Promise<void> {
  const group = revokeGroupTarget.value;
  if (!group) return;
  try {
    await revokeGroup(group);
  } finally {
    if (revokeGroupTarget.value?.key === group.key) revokeGroupTarget.value = null;
  }
}

async function confirmDeleteGroup(): Promise<void> {
  const group = deleteTarget.value;
  deleteTarget.value = null;
  if (!group || busyGroups.has(group.key)) return;
  busyGroups.add(group.key);
  delete cardErrors[group.key];
  let firstError: unknown = null;
  let revoked = 0;
  const targets = activeSessions(group);
  try {
    await mcpHttpStop(group.principal_id).catch(() => undefined);
    for (const session of targets) {
      try {
        await api.adminSessionRevoke(
          { session_id: session.session_id },
          newIdempotencyKey("admin.session.revoke"),
        );
        revoked += 1;
      } catch (caught) {
        if (firstError === null) firstError = caught;
      }
    }
    if (group.profile) {
      try {
        await removeAgentProfile(group.principal_id);
      } catch (caught) {
        if (firstError === null) firstError = caught;
      }
    }
    if (firstError !== null) {
      cardErrors[group.key] = normalizeError(firstError);
      notifyError(
        revoked > 0
          ? `部分操作未完成（已撤销 ${revoked}/${targets.length} 个连接）`
          : "删除失败",
        firstError,
      );
    } else {
      notify({
        kind: "success",
        title: group.profile
          ? `已删除智能体「${displayName(group)}」`
          : "已删除未命名连接",
      });
    }
    await load();
  } finally {
    busyGroups.delete(group.key);
  }
}

async function refreshSession(group: AgentSessionGroup, session: SessionInfo): Promise<void> {
  if (busySessionId.value !== null) return;
  busySessionId.value = session.session_id;
  delete cardErrors[group.key];
  try {
    const ttl = Number(refreshTtl[session.session_id] ?? (session.never_expires ? "0" : "86400"));
    await api.adminSessionRefresh(
      { session_id: session.session_id, ttl_seconds: ttl },
      newIdempotencyKey("admin.session.refresh"),
    );
    notify({
      kind: "success",
      title: ttl === 0 ? "会话有效期已设为永久有效" : "会话已续期",
    });
    await load();
  } catch (caught) {
    cardErrors[group.key] = normalizeError(caught);
    notifyError("续期失败", caught);
  } finally {
    busySessionId.value = null;
  }
}

async function setSessionTier(group: AgentSessionGroup, session: SessionInfo): Promise<void> {
  if (busySessionId.value !== null) return;
  busySessionId.value = session.session_id;
  delete cardErrors[group.key];
  try {
    const tier = tierChoice[session.session_id] ?? session.tier;
    await api.adminSessionSetTier(
      { session_id: session.session_id, tier },
      newIdempotencyKey("admin.session.set_tier"),
    );
    notify({ kind: "success", title: `已将该会话权限设为「${label(TIER_LABELS, tier)}」` });
    await load();
  } catch (caught) {
    cardErrors[group.key] = normalizeError(caught);
    notifyError("调整权限失败", caught);
  } finally {
    busySessionId.value = null;
  }
}

async function confirmRevokeSession(): Promise<void> {
  const target = sessionRevokeTarget.value;
  if (!target || busySessionId.value !== null) return;
  busySessionId.value = target.session.session_id;
  try {
    await api.adminSessionRevoke(
      { session_id: target.session.session_id },
      newIdempotencyKey("admin.session.revoke"),
    );
    notify({ kind: "success", title: "会话已撤销" });
    await load();
  } catch (caught) {
    notifyError("撤销会话失败", caught);
  } finally {
    busySessionId.value = null;
    if (sessionRevokeTarget.value === target) sessionRevokeTarget.value = null;
  }
}
</script>

<template>
  <div class="mx-auto flex min-w-0 max-w-6xl flex-col gap-4">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div role="tablist" class="tabs tabs-box w-fit">
        <button
          v-for="tab in AGENTS_TABS"
          :key="tab.id"
          type="button"
          role="tab"
          class="tab"
          :class="{ 'tab-active': navigation.agentsTab === tab.id }"
          :aria-selected="navigation.agentsTab === tab.id"
          @click="navigation.agentsTab = tab.id"
        >
          {{ tab.label }}
        </button>
      </div>
      <button type="button" class="btn btn-primary btn-sm" @click="openConnect">连接 AI</button>
    </div>

    <template v-if="navigation.agentsTab === 'agents'">
      <div class="alert alert-info alert-soft text-sm">
        <span>本机 AI 可以自动以只读方式连接素材库；写入内容和导出文件需要你授权。请只连接你信任的 AI 客户端。</span>
      </div>

      <div class="flex flex-wrap items-center gap-2 text-xs text-base-content/60">
        <span>{{ visibleGroups.length }} 个智能体</span>
        <span>·</span>
        <span>{{ visibleSessionCount }} 条会话记录</span>
        <button type="button" class="btn btn-ghost btn-xs" :disabled="loader.loading.value" @click="load">
          刷新
        </button>
      </div>

      <ErrorNotice v-if="loader.error.value" :error="loader.error.value" title="读取智能体连接失败" />
      <ErrorNotice v-if="outputRoots.error" :error="outputRoots.error" title="读取导出目录失败" compact />

      <div
        v-if="loader.loading.value && sessions.length === 0"
        class="flex items-center gap-2 text-sm text-base-content/60"
      >
        <span class="loading loading-spinner loading-sm"></span>
        正在读取连接…
      </div>

      <EmptyState
        v-else-if="visibleGroups.length === 0"
        title="还没有连接 AI"
        description="点击右上方“连接 AI”，把配置复制或写入你的 AI 客户端；客户端首次连接后会以只读权限出现在这里。"
        action-label="连接 AI"
        @action="openConnect"
      />

      <div v-else class="grid gap-4 xl:grid-cols-2">
        <section v-for="group in visibleGroups" :key="group.key" class="card bg-base-100 shadow-sm">
          <div class="card-body gap-3 p-4">
            <div class="flex flex-wrap items-start justify-between gap-2">
              <div class="min-w-0">
                <div class="flex flex-wrap items-center gap-2">
                  <h3 class="truncate text-base font-semibold">{{ displayName(group) }}</h3>
                  <Badge
                    :text="label(AGENT_GROUP_STATUS_LABELS, group.status)"
                    :tone="GROUP_STATUS_TONE[group.status] ?? 'neutral'"
                  />
                  <Badge
                    v-if="group.active_count > 0"
                    :text="`${group.active_count} 个有效连接`"
                    tone="ghost"
                  />
                </div>
                <div class="mt-0.5 flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-base-content/60">
                  <span>{{ clientLabel(group) }}</span>
                  <span>{{ lastUsedText(group) }}</span>
                </div>
                <div v-if="!group.matched" class="mt-0.5 text-xs text-warning">
                  尚未保存名称的匿名连接；保存后可生成或更新客户端配置。
                </div>
              </div>
              <div class="flex shrink-0 flex-wrap items-center gap-1">
                <button
                  v-if="!group.matched"
                  type="button"
                  class="btn btn-primary btn-xs"
                  @click="openNaming(group)"
                >
                  命名并保存
                </button>
                <button
                  v-else
                  type="button"
                  class="btn btn-outline btn-xs"
                  @click="openConnectConfig(group)"
                >
                  连接配置
                </button>
              </div>
            </div>

            <div class="rounded-box border border-base-300 p-3">
              <div class="mb-2 flex flex-wrap items-center justify-between gap-1">
                <span class="text-sm font-medium">权限</span>
                <span v-if="group.active_count === 0" class="text-xs text-base-content/60">
                  等待客户端首次连接后设置权限
                </span>
                <span v-else class="text-xs text-base-content/60">对当前所有有效连接生效</span>
              </div>
              <div class="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <button
                  v-for="tier in TIERS"
                  :key="tier"
                  type="button"
                  class="btn btn-sm w-full whitespace-normal"
                  :class="currentTier(group) === tier ? 'btn-primary' : 'btn-outline'"
                  :disabled="tierDisabled(group)"
                  :aria-pressed="currentTier(group) === tier"
                  @click="requestTierChange(group, tier)"
                >
                  {{ label(TIER_LABELS, tier) }}
                </button>
              </div>
              <div class="mt-2 text-xs text-base-content/60">
                {{ label(TIER_DESCRIPTIONS, currentTier(group)) }}
              </div>
              <div
                v-if="group.active_count > 0 && hasMixedTiers(group)"
                class="mt-1 text-xs text-warning"
              >
                当前有效连接的权限不一致（显示为其中最高档位）；点击任一档位可统一全部有效连接。
              </div>
            </div>

            <div class="rounded-box border border-base-300 p-3">
              <div class="mb-2 flex flex-wrap items-center justify-between gap-1">
                <span class="text-sm font-medium">允许导出到</span>
                <span v-if="group.active_count === 0" class="text-xs text-base-content/60">
                  连接有效后才能授权导出目录
                </span>
              </div>
              <div v-if="group.active_count === 0" class="text-xs text-base-content/60">
                等待客户端连接后再设置。
              </div>
              <template v-else>
                <div
                  v-if="outputRoots.loading && outputRoots.items.length === 0"
                  class="flex items-center gap-2 text-xs text-base-content/60"
                >
                  <span class="loading loading-spinner loading-xs"></span>
                  正在读取导出目录…
                </div>
                <div
                  v-else-if="outputRoots.items.length === 0 && !outputRoots.error"
                  class="flex flex-wrap items-center gap-2 text-xs text-base-content/60"
                >
                  <span>还没有登记导出目录。</span>
                  <button
                    type="button"
                    class="btn btn-ghost btn-xs"
                    @click="openSettings('delivery')"
                  >
                    去登记导出目录
                  </button>
                </div>
                <div v-else-if="outputRoots.items.length > 0" class="flex flex-col gap-1">
                  <label
                    v-for="root in outputRoots.items"
                    :key="root.root_id"
                    class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs"
                  >
                    <input
                      type="checkbox"
                      class="checkbox checkbox-sm"
                      :checked="groupHasRoot(group, root.root_id)"
                      :disabled="busyGroups.has(group.key)"
                      @change="onRootToggle(group, root, $event)"
                    />
                    <span class="font-medium">{{ root.label?.trim() || `目录 ${shortId(root.root_id)}` }}</span>
                    <span class="break-all font-mono text-base-content/60">{{ root.path }}</span>
                  </label>
                </div>
                <div v-if="group.output_root_ids.length === 0" class="mt-1 text-xs text-base-content/60">
                  未允许导出到任何目录
                </div>
                <div
                  v-for="rootId in unknownRootIds(group)"
                  :key="rootId"
                  class="mt-1 text-xs text-warning"
                >
                  已授权但未登记的目录：<span class="break-all font-mono">{{ rootId }}</span>
                </div>
              </template>
            </div>

            <ErrorNotice
              v-if="cardErrors[group.key]"
              :error="cardErrors[group.key]"
              title="部分操作未完成"
              compact
            />

            <div class="flex flex-wrap items-center gap-2">
              <button
                v-if="group.active_count > 0"
                type="button"
                class="btn btn-outline btn-error btn-xs"
                :disabled="busyGroups.has(group.key)"
                @click="revokeGroupTarget = group"
              >
                撤销连接
              </button>
              <button
                type="button"
                class="btn btn-outline btn-error btn-xs"
                :disabled="busyGroups.has(group.key)"
                @click="deleteTarget = group"
              >
                {{ group.profile ? "删除智能体" : "删除连接" }}
              </button>
              <button type="button" class="btn btn-ghost btn-xs" @click="openAgents('activity')">
                查看活动
              </button>
            </div>

            <details class="rounded-box border border-base-300 bg-base-200/40 px-3 py-2">
              <summary class="cursor-pointer select-none text-sm font-medium">技术详情</summary>
              <div class="mt-3 flex flex-col gap-3 text-xs">
                <div class="grid grid-cols-1 gap-x-3 gap-y-1 sm:grid-cols-[auto_1fr]">
                  <span class="text-base-content/60">主体 ID</span>
                  <span class="break-all font-mono">{{ group.principal_id }}</span>
                  <span class="text-base-content/60">主体类型</span>
                  <span>{{ label(PRINCIPAL_KIND_LABELS, group.principal_kind) }}</span>
                  <span class="text-base-content/60">客户端 / 适配器</span>
                  <span>{{ group.client_name ?? "—" }} · {{ group.adapter ?? "—" }}</span>
                  <span class="text-base-content/60">已授权导出目录</span>
                  <span class="break-all">
                    {{ group.output_root_ids.length > 0 ? group.output_root_ids.join("、") : "无" }}
                  </span>
                  <span class="text-base-content/60">会话数</span>
                  <span>
                    {{ group.sessions.length }}（有效 {{ group.active_count }}，已过期
                    {{ group.expired_count }}，已撤销 {{ group.revoked_count }}）
                  </span>
                </div>

                <div>
                  <div class="mb-1 text-base-content/60">会话记录（{{ group.sessions.length }}）</div>
                  <div v-if="group.sessions.length === 0" class="text-base-content/60">
                    还没有会话记录。
                  </div>
                  <div v-else class="flex flex-col gap-2">
                    <div
                      v-for="session in group.sessions"
                      :key="session.session_id"
                      class="rounded border border-base-300 bg-base-100 p-2"
                    >
                      <div class="flex flex-wrap items-center gap-1">
                        <span class="font-mono" :title="session.session_id">
                          {{ shortId(session.session_id) }}
                        </span>
                        <Badge
                          :text="label(SESSION_STATUS_LABELS, session.status)"
                          :tone="STATUS_TONE[session.status] ?? 'neutral'"
                        />
                        <Badge
                          :text="label(TIER_LABELS, session.tier)"
                          :tone="TIER_TONE[session.tier] ?? 'neutral'"
                        />
                        <span class="text-base-content/60">
                          {{ session.adapter }}{{ session.client_name ? ` / ${session.client_name}` : "" }}
                        </span>
                      </div>
                      <div class="mt-1 grid grid-cols-1 gap-x-3 gap-y-0.5 sm:grid-cols-[auto_1fr]">
                        <span class="text-base-content/60">过期</span>
                        <span>{{ session.never_expires ? "永不过期" : formatTime(session.expires_at) }}</span>
                        <span class="text-base-content/60">配额</span>
                        <span>{{ quotaText(session.quota) }}</span>
                        <span class="text-base-content/60">创建 / 最近使用 / 撤销</span>
                        <span>
                          {{ formatTime(session.created_at) }} · {{ formatTime(session.last_used_at) }} ·
                          {{ formatTime(session.revoked_at) }}
                        </span>
                        <span class="text-base-content/60">已授权导出目录</span>
                        <span class="break-all">
                          {{
                            session.scope.output_root_ids?.length
                              ? session.scope.output_root_ids.join("、")
                              : "无"
                          }}
                        </span>
                      </div>
                      <div
                        v-if="session.status !== 'revoked'"
                        class="mt-2 flex flex-wrap items-end gap-2"
                      >
                        <div v-if="!session.never_expires" class="flex items-end gap-1">
                          <label class="form-control">
                            <span class="mb-0.5 text-[11px] text-base-content/60">有效期</span>
                            <select v-model="refreshTtl[session.session_id]" class="select select-xs">
                              <option
                                v-for="option in TTL_OPTIONS"
                                :key="option.value"
                                :value="option.value"
                              >
                                {{ option.text }}
                              </option>
                            </select>
                          </label>
                          <button
                            type="button"
                            class="btn btn-xs"
                            :disabled="
                              busySessionId === session.session_id || busyGroups.has(group.key)
                            "
                            @click="refreshSession(group, session)"
                          >
                            应用
                          </button>
                        </div>
                        <div class="flex items-end gap-1">
                          <label class="form-control">
                            <span class="mb-0.5 text-[11px] text-base-content/60">单独调整档位</span>
                            <select v-model="tierChoice[session.session_id]" class="select select-xs">
                              <option v-for="tier in TIERS" :key="tier" :value="tier">
                                {{ label(TIER_LABELS, tier) }}
                              </option>
                            </select>
                          </label>
                          <button
                            type="button"
                            class="btn btn-xs"
                            :disabled="
                              busySessionId === session.session_id || busyGroups.has(group.key)
                            "
                            @click="setSessionTier(group, session)"
                          >
                            调整
                          </button>
                        </div>
                        <button
                          type="button"
                          class="btn btn-outline btn-error btn-xs"
                          :disabled="
                            busySessionId === session.session_id || busyGroups.has(group.key)
                          "
                          @click="sessionRevokeTarget = { groupKey: group.key, session }"
                        >
                          撤销此会话
                        </button>
                      </div>
                      <div class="mt-2">
                        <JsonDetails :value="session" label="查看此会话 JSON" />
                      </div>
                    </div>
                  </div>
                  <div class="mt-2">
                    <JsonDetails :value="group.sessions" label="查看全部会话 JSON" />
                  </div>
                </div>

                <div
                  v-if="group.profile"
                  class="flex flex-wrap items-center justify-between gap-2 border-t border-base-300 pt-2"
                >
                  <span class="text-base-content/60">
                    档案创建于 {{ formatTime(group.profile.created_at) }} · 客户端预设
                    {{ group.profile.client_preset }}
                  </span>
                </div>
              </div>
            </details>
          </div>
        </section>
      </div>

      <ManualSessionIssue @issued="onManualIssued" />
    </template>

    <ActivityView v-else />

    <AgentConnectDialog
      :open="connectOpen"
      :existing-profile="connectProfile"
      @close="closeConnect"
      @saved="onProfileSaved"
    />

    <dialog class="modal" :class="{ 'modal-open': namingGroup !== null }">
      <div class="modal-box max-w-md">
        <h3 class="text-lg font-semibold">给这个连接命名</h3>
        <p class="mt-1 text-xs text-base-content/60">
          保存名称后，这个连接会归到对应智能体卡片，并可生成或更新客户端配置；会话与权限保持不变。
        </p>
        <div class="mt-3 flex flex-col gap-2">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">智能体名称（必填）</span>
            <input
              v-model="namingText"
              class="input input-sm w-full"
              maxlength="64"
              placeholder="例如：素材整理助手"
              @keydown.enter.prevent="saveNaming"
            />
          </label>
          <div v-if="namingGroup" class="text-xs text-base-content/60">
            连接主体：<span class="break-all font-mono">{{ namingGroup.principal_id }}</span>
          </div>
          <div v-if="namingInvalid" class="text-xs text-error">请填写智能体名称。</div>
        </div>
        <div class="modal-action">
          <button
            type="button"
            class="btn btn-ghost btn-sm"
            :disabled="namingBusy"
            @click="namingGroup = null"
          >
            取消
          </button>
          <button type="button" class="btn btn-primary btn-sm" :disabled="namingBusy" @click="saveNaming">
            <span v-if="namingBusy" class="loading loading-spinner loading-xs"></span>
            保存名称
          </button>
        </div>
      </div>
      <div class="modal-backdrop" @click="!namingBusy && (namingGroup = null)"></div>
    </dialog>

    <ConfirmDialog
      :open="revokeGroupTarget !== null"
      title="撤销连接"
      :message="
        revokeGroupTarget
          ? `撤销「${displayName(revokeGroupTarget)}」当前所有有效会话后，权限会重置为只读；下一次 AI 调用会自动打开新的只读会话。若要彻底断开，请在 AI 客户端中移除对应的 MCP 配置。确定撤销 ${activeSessions(revokeGroupTarget).length} 个连接吗？`
          : ''
      "
      confirm-label="撤销连接"
      danger
      :busy="revokeGroupTarget !== null && busyGroups.has(revokeGroupTarget.key)"
      @confirm="confirmRevokeGroup"
      @cancel="revokeGroupTarget = null"
    />

    <ConfirmDialog
      :open="pendingTierConfirm !== null"
      title="授予内容写入权限"
      :message="tierConfirmMessage"
      confirm-label="授予权限"
      danger
      :busy="pendingTierConfirm !== null && busyGroups.has(pendingTierConfirm.groupKey)"
      @confirm="confirmFullTier"
      @cancel="pendingTierConfirm = null"
    />

    <ConfirmDialog
      :open="deleteTarget !== null"
      :title="deleteTitle"
      :message="deleteMessage"
      confirm-label="删除"
      danger
      :busy="deleteTarget !== null && busyGroups.has(deleteTarget.key)"
      @confirm="confirmDeleteGroup"
      @cancel="deleteTarget = null"
    />

    <ConfirmDialog
      :open="sessionRevokeTarget !== null"
      title="撤销此会话"
      :message="
        sessionRevokeTarget
          ? `撤销会话 ${shortId(sessionRevokeTarget.session.session_id)} 后，它立即失效且不可恢复。确定撤销吗？`
          : ''
      "
      confirm-label="撤销"
      danger
      :busy="
        sessionRevokeTarget !== null && busySessionId === sessionRevokeTarget.session.session_id
      "
      @confirm="confirmRevokeSession"
      @cancel="sessionRevokeTarget = null"
    />
  </div>
</template>
