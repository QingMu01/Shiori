<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../components/Badge.vue";
import ConfirmDialog from "../components/ConfirmDialog.vue";
import ErrorNotice from "../components/ErrorNotice.vue";
import JsonDetails from "../components/JsonDetails.vue";
import { useLoader } from "../composables/useLoader.ts";
import { api } from "../core/api.ts";
import { formatBytes, formatTime, shortId } from "../core/format.ts";
import { PRINCIPAL_KIND_LABELS, SESSION_STATUS_LABELS, TIER_LABELS, label } from "../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type { ApiError, IssueSessionResult, OutputRootInfo, SessionInfo, SessionStatus } from "../core/types.ts";
import { connection } from "../stores/connection.ts";
import { events } from "../stores/events.ts";
import { notify, notifyError } from "../stores/notice.ts";
import { loadOutputRoots, outputRoots } from "../stores/outputRoots.ts";

const TIER_TONE = {
  read_only: "ghost",
  metadata_write: "info",
  full_content_write: "warning",
} as const;
const STATUS_TONE = {
  active: "success",
  expired: "warning",
  revoked: "error",
} as const;
const TTL_OPTIONS = [
  { value: "3600", text: "1 小时" },
  { value: "86400", text: "1 天" },
  { value: "604800", text: "7 天" },
  { value: "2592000", text: "30 天" },
  { value: "0", text: "无限制" },
];
const TIERS = ["read_only", "metadata_write", "full_content_write"] as const;

const sessions = ref<SessionInfo[]>([]);
const loader = useLoader();
const includeRevoked = ref(true);
const statusFilter = ref<"all" | SessionStatus>("all");
const expanded = reactive(new Set<string>());
const busyId = ref<string | null>(null);
const refreshTtl = reactive<Record<string, string>>({});
const tierChoice = reactive<Record<string, string>>({});
const revokeTarget = ref<SessionInfo | null>(null);
const scopeBusy = ref<string | null>(null);
const issued = ref<IssueSessionResult | null>(null);
const copied = ref(false);
const issuing = ref(false);

const form = reactive({
  principal_kind: "ai",
  principal_id: "",
  display_name: "",
  adapter: "mcp",
  custom_adapter: "",
  client_name: "",
  tier: "read_only" as (typeof TIERS)[number],
  ttl_seconds: "86400",
  quota_minute: "",
  quota_day: "",
  quota_batch: "",
  quota_bytes: "",
  output_root_ids: [] as string[],
});
const issueError = ref<ApiError | null>(null);

/** Blank quota fields are omitted so Core applies "unlimited". */
function quotaValue(text: string): number | undefined {
  const trimmed = text.trim();
  return trimmed === "" ? undefined : Number(trimmed);
}

const visible = computed(() =>
  statusFilter.value === "all" ? sessions.value : sessions.value.filter((item) => item.status === statusFilter.value),
);

async function load(): Promise<void> {
  const result = await loader.run(() => api.adminSessionList({ include_revoked: includeRevoked.value }));
  if (result) sessions.value = result.sessions;
}

onMounted(() => {
  void load();
  void loadOutputRoots(true);
});

// `session.changed` events (issue, refresh, tier change, revoke) refresh the table.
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
watch(includeRevoked, () => void load());

function toggle(session: SessionInfo): void {
  const id = session.session_id;
  if (expanded.has(id)) {
    expanded.delete(id);
    return;
  }
  expanded.add(id);
  // Defaults follow the session's current values.
  refreshTtl[id] ??= session.never_expires ? "0" : "86400";
  tierChoice[id] ??= session.tier;
}

function expiryText(session: SessionInfo): string {
  return session.never_expires ? "永不过期" : formatTime(session.expires_at);
}

function quotaText(quota: SessionInfo["quota"]): string {
  const parts: string[] = [];
  if (quota.max_requests_per_minute !== undefined) parts.push(`${quota.max_requests_per_minute}/分钟`);
  if (quota.max_requests_per_day !== undefined) parts.push(`${quota.max_requests_per_day}/天`);
  if (quota.max_batch_size !== undefined) parts.push(`批量 ≤${quota.max_batch_size}`);
  if (quota.max_content_bytes !== undefined) parts.push(`内容 ≤${formatBytes(quota.max_content_bytes)}`);
  return parts.length > 0 ? parts.join(" · ") : "不限";
}

function hasRoot(session: SessionInfo, rootId: string): boolean {
  return session.scope.output_root_ids?.includes(rootId) ?? false;
}

function unknownRootIds(session: SessionInfo): string[] {
  const known = new Set(outputRoots.items.map((root) => root.root_id));
  return (session.scope.output_root_ids ?? []).filter((rootId) => !known.has(rootId));
}

function rootScopeKey(session: SessionInfo, root: OutputRootInfo): string {
  return `${session.session_id}:${root.root_id}`;
}

async function toggleRoot(session: SessionInfo, root: OutputRootInfo, granted: boolean): Promise<boolean> {
  scopeBusy.value = rootScopeKey(session, root);
  try {
    if (granted) {
      await api.adminOutputRootGrant(
        { session_id: session.session_id, root_id: root.root_id },
        newIdempotencyKey("admin.output_root.grant"),
      );
      notify({ kind: "success", title: `已授予输出根 ${root.label || shortId(root.root_id)}` });
    } else {
      await api.adminOutputRootRevoke(
        { session_id: session.session_id, root_id: root.root_id },
        newIdempotencyKey("admin.output_root.revoke"),
      );
      notify({ kind: "success", title: `已撤销输出根 ${root.label || shortId(root.root_id)}` });
    }
    await load();
    return true;
  } catch (error) {
    notifyError(granted ? "授予输出根失败" : "撤销输出根失败", error);
    return false;
  } finally {
    scopeBusy.value = null;
  }
}

async function onRootToggle(session: SessionInfo, root: OutputRootInfo, event: Event): Promise<void> {
  const input = event.target as HTMLInputElement;
  const granted = input.checked;
  const ok = await toggleRoot(session, root, granted);
  if (!ok) input.checked = !granted;
}

async function refreshSession(session: SessionInfo): Promise<void> {
  busyId.value = session.session_id;
  try {
    const ttl = Number(refreshTtl[session.session_id] ?? (session.never_expires ? "0" : "86400"));
    await api.adminSessionRefresh(
      { session_id: session.session_id, ttl_seconds: ttl },
      newIdempotencyKey("admin.session.refresh"),
    );
    notify({ kind: "success", title: ttl === 0 ? "会话有效期已设为无限制（令牌不变）" : "会话已续期（令牌不变）" });
    await load();
  } catch (error) {
    notifyError("续期失败", error);
  } finally {
    busyId.value = null;
  }
}

async function changeTier(session: SessionInfo): Promise<void> {
  busyId.value = session.session_id;
  try {
    const tier = tierChoice[session.session_id] ?? session.tier;
    await api.adminSessionSetTier(
      { session_id: session.session_id, tier },
      newIdempotencyKey("admin.session.set_tier"),
    );
    notify({ kind: "success", title: `档位已调整为 ${label(TIER_LABELS, tier)}` });
    await load();
  } catch (error) {
    notifyError("调整档位失败", error);
  } finally {
    busyId.value = null;
  }
}

async function revokeConfirmed(): Promise<void> {
  const session = revokeTarget.value;
  if (!session) return;
  busyId.value = session.session_id;
  try {
    await api.adminSessionRevoke({ session_id: session.session_id }, newIdempotencyKey("admin.session.revoke"));
    notify({ kind: "success", title: "会话已撤销，该令牌立即失效" });
    revokeTarget.value = null;
    await load();
  } catch (error) {
    notifyError("撤销失败", error);
  } finally {
    busyId.value = null;
  }
}

async function issue(): Promise<void> {
  issuing.value = true;
  issueError.value = null;
  const quota: Record<string, unknown> = {};
  const minute = quotaValue(form.quota_minute);
  const day = quotaValue(form.quota_day);
  const batch = quotaValue(form.quota_batch);
  const bytes = quotaValue(form.quota_bytes);
  if (minute !== undefined) quota.max_requests_per_minute = minute;
  if (day !== undefined) quota.max_requests_per_day = day;
  if (batch !== undefined) quota.max_batch_size = batch;
  if (bytes !== undefined) quota.max_content_bytes = bytes;
  const adapter = form.adapter === "other" ? form.custom_adapter.trim() : form.adapter;
  try {
    const result = await api.adminSessionIssue({
      principal: {
        kind: form.principal_kind,
        id: form.principal_id.trim(),
        ...(form.display_name.trim() ? { display_name: form.display_name.trim() } : {}),
      },
      adapter,
      ...(form.client_name.trim() ? { client_name: form.client_name.trim() } : {}),
      tier: form.tier,
      ttl_seconds: Number(form.ttl_seconds),
      ...(Object.keys(quota).length > 0 ? { quota } : {}),
      ...(form.output_root_ids.length > 0 && connection.server
        ? {
            scope: {
              library_id: connection.server.server.library_id,
              output_root_ids: [...form.output_root_ids],
            },
          }
        : {}),
    });
    issued.value = result;
    copied.value = false;
    form.output_root_ids = [];
    notify({ kind: "success", title: "会话已签发" });
    await load();
  } catch (error) {
    issueError.value = normalizeError(error);
  } finally {
    issuing.value = false;
  }
}

async function copyToken(): Promise<void> {
  if (!issued.value) return;
  try {
    await navigator.clipboard.writeText(issued.value.token);
    copied.value = true;
  } catch {
    copied.value = false;
    notify({ kind: "warning", title: "复制失败，请手动选中令牌复制" });
  }
}
</script>

<template>
  <div class="mx-auto flex max-w-6xl flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">会话</h2>
        <div class="text-sm text-base-content/70">
          AI 适配器连接时会自动注册只读会话（任意主体、任意适配器，默认永不过期），无需手动签发；需要写入或内容能力时再在这里调整档位，并可按需授权输出根或撤销会话。
        </div>
        <div class="flex flex-wrap items-center gap-3 text-sm">
          <label class="flex cursor-pointer items-center gap-2 whitespace-nowrap">
            <input v-model="includeRevoked" type="checkbox" class="checkbox checkbox-sm" />
            包含已撤销会话
          </label>
          <label class="flex items-center gap-2 whitespace-nowrap">
            状态
            <select v-model="statusFilter" class="select select-sm">
              <option value="all">全部</option>
              <option value="active">有效</option>
              <option value="expired">已过期</option>
              <option value="revoked">已撤销</option>
            </select>
          </label>
          <span class="text-xs text-base-content/60">{{ visible.length }} / {{ sessions.length }} 个会话</span>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="loader.loading.value" @click="load">刷新</button>
        </div>
        <ErrorNotice v-if="loader.error.value" :error="loader.error.value" title="读取会话列表失败" />
        <div v-if="loader.loading.value && sessions.length === 0" class="loading loading-spinner loading-sm"></div>
        <div v-else-if="visible.length === 0" class="text-sm text-base-content/60">没有符合条件的会话。</div>
        <div v-else class="overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>主体</th>
                <th>适配器 / 客户端</th>
                <th>档位</th>
                <th>状态</th>
                <th>过期</th>
                <th class="hidden xl:table-cell">创建</th>
                <th class="hidden xl:table-cell">最近使用</th>
                <th class="hidden xl:table-cell">撤销时间</th>
                <th class="hidden xl:table-cell">配额</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              <template v-for="session in visible" :key="session.session_id">
                <tr class="hover">
                  <td class="whitespace-nowrap">
                    <div class="flex items-center gap-1">
                      <Badge :text="label(PRINCIPAL_KIND_LABELS, session.principal.kind)" tone="ghost" />
                      <span class="font-medium">{{ session.principal.display_name || session.principal.id }}</span>
                    </div>
                    <div class="font-mono text-xs text-base-content/60">{{ session.principal.id }}</div>
                  </td>
                  <td class="whitespace-nowrap">
                    <div>{{ session.adapter }}</div>
                    <div v-if="session.client_name" class="text-xs text-base-content/60">{{ session.client_name }}</div>
                  </td>
                  <td><Badge :text="label(TIER_LABELS, session.tier)" :tone="TIER_TONE[session.tier] ?? 'neutral'" /></td>
                  <td><Badge :text="label(SESSION_STATUS_LABELS, session.status)" :tone="STATUS_TONE[session.status] ?? 'neutral'" /></td>
                  <td class="text-xs whitespace-nowrap">{{ expiryText(session) }}</td>
                  <td class="hidden text-xs xl:table-cell">{{ formatTime(session.created_at) }}</td>
                  <td class="hidden text-xs xl:table-cell">{{ formatTime(session.last_used_at) }}</td>
                  <td class="hidden text-xs xl:table-cell">{{ formatTime(session.revoked_at) }}</td>
                  <td class="hidden max-w-48 text-xs xl:table-cell">{{ quotaText(session.quota) }}</td>
                  <td class="whitespace-nowrap">
                    <button type="button" class="btn btn-ghost btn-xs" @click="toggle(session)">
                      {{ expanded.has(session.session_id) ? "收起" : "操作" }}
                    </button>
                  </td>
                </tr>
                <tr v-if="expanded.has(session.session_id)">
                  <td colspan="10" class="bg-base-200">
                    <div class="flex flex-col gap-3 p-2 text-sm">
                      <div class="break-all font-mono text-xs text-base-content/60">
                        会话 {{ session.session_id }} · 库 {{ session.scope.library_id }} · 创建 {{ formatTime(session.created_at) }} · 最近使用 {{ formatTime(session.last_used_at) }} · 输出根授权 {{ session.scope.output_root_ids?.length ?? 0 }}
                      </div>
                      <div class="rounded border border-base-300 p-2 text-xs">
                        <div class="mb-1 flex items-center justify-between gap-2">
                          <span class="text-sm font-medium">输出根授权</span>
                          <button
                            type="button"
                            class="btn btn-ghost btn-xs"
                            :disabled="outputRoots.loading"
                            @click="loadOutputRoots(true)"
                          >
                            刷新输出根
                          </button>
                        </div>
                        <div class="mb-2 text-base-content/60">
                          勾选表示允许该会话向对应输出根导出。数据会话只能看到不透明的 root ID，这里的规范路径仅管理员可见。
                        </div>
                        <ErrorNotice v-if="outputRoots.error" :error="outputRoots.error" title="读取输出根失败" compact />
                        <div v-else-if="outputRoots.loading && outputRoots.items.length === 0" class="loading loading-spinner loading-xs"></div>
                        <div v-else-if="outputRoots.items.length === 0" class="text-base-content/60">
                          还没有登记输出根，请先到“管理设置 > 输出根”登记。
                        </div>
                        <div v-else class="flex flex-col gap-1">
                          <label
                            v-for="root in outputRoots.items"
                            :key="root.root_id"
                            class="flex flex-wrap items-center gap-2"
                            :class="{ 'opacity-60': session.status === 'revoked' }"
                          >
                            <input
                              type="checkbox"
                              class="checkbox checkbox-xs"
                              :checked="hasRoot(session, root.root_id)"
                              :disabled="scopeBusy !== null || session.status === 'revoked'"
                              @change="onRootToggle(session, root, $event)"
                            />
                            <span class="font-mono break-all">{{ root.path }}</span>
                            <Badge v-if="root.label" :text="root.label" tone="ghost" />
                            <span class="font-mono text-base-content/50" :title="root.root_id">#{{ root.root_id.slice(0, 8) }}</span>
                          </label>
                        </div>
                        <div v-for="rootId in unknownRootIds(session)" :key="rootId" class="mt-1 text-warning">
                          已授权但未登记的输出根：<span class="font-mono">{{ rootId }}</span>
                        </div>
                        <div v-if="scopeBusy" class="mt-1 text-base-content/60">正在更新输出根授权…</div>
                      </div>
                      <div v-if="session.status !== 'revoked'" class="flex flex-wrap items-end gap-4">
                        <div v-if="!session.never_expires" class="flex flex-wrap items-end gap-2">
                          <label class="form-control">
                            <span class="mb-1 text-xs text-base-content/60">有效期</span>
                            <select v-model="refreshTtl[session.session_id]" class="select select-sm">
                              <option v-for="option in TTL_OPTIONS" :key="option.value" :value="option.value">{{ option.text }}</option>
                            </select>
                          </label>
                          <button
                            type="button"
                            class="btn btn-sm"
                            :disabled="busyId === session.session_id"
                            title="相同或更短的时长不会缩短现有有效期；选择“无限制”会永久有效，令牌不变"
                            @click="refreshSession(session)"
                          >
                            应用有效期
                          </button>
                        </div>
                        <span v-else class="pb-1 text-xs text-base-content/60">该会话永不过期，撤销前持续有效。</span>
                        <div class="flex flex-wrap items-end gap-2">
                          <label class="form-control">
                            <span class="mb-1 text-xs text-base-content/60">档位</span>
                            <select v-model="tierChoice[session.session_id]" class="select select-sm">
                              <option v-for="tier in TIERS" :key="tier" :value="tier">{{ label(TIER_LABELS, tier) }}</option>
                            </select>
                          </label>
                          <button type="button" class="btn btn-sm" :disabled="busyId === session.session_id" @click="changeTier(session)">
                            调整档位
                          </button>
                        </div>
                      </div>
                      <div class="flex flex-wrap items-center gap-4">
                        <button
                          v-if="session.status !== 'revoked'"
                          type="button"
                          class="btn btn-outline btn-error btn-sm"
                          @click="revokeTarget = session"
                        >
                          撤销会话
                        </button>
                        <JsonDetails :value="session" label="查看完整会话信息" />
                      </div>
                    </div>
                  </td>
                </tr>
              </template>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <section v-if="issued" class="card border-warning bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">
            新会话已签发：{{ issued.session.principal.display_name || issued.session.principal.id }}
            <Badge :text="shortId(issued.session.session_id)" tone="ghost" />
          </h2>
          <button type="button" class="btn btn-ghost btn-xs" @click="issued = null">我已保存</button>
        </div>
        <div class="alert alert-warning alert-soft text-sm">
          令牌只显示这一次：Core 只保存令牌的哈希，关闭后无法再次取回。请立即交给对应的 AI 客户端（例如写入
          <code class="rounded bg-base-200 px-1">SHIORI_SESSION_TOKEN</code>）。
        </div>
        <div class="flex items-center gap-2">
          <input class="input input-sm w-full font-mono" :value="issued.token" readonly />
          <button type="button" class="btn btn-sm" @click="copyToken">{{ copied ? "已复制" : "复制" }}</button>
        </div>
      </div>
    </section>

    <details class="card bg-base-100 shadow-sm">
      <summary class="cursor-pointer px-4 py-3 text-base font-semibold">手动签发会话令牌（可选，用于显式令牌或自定义配额/档位）</summary>
      <div class="card-body gap-3 border-t border-base-300">
        <div class="text-sm text-base-content/70">
          通常无需手动签发：适配器会自动打开只读会话。此表单仅用于预先签发显式令牌；会话默认只读，绑定当前库，参数的合法范围由 Core 判定。
        </div>
        <ErrorNotice v-if="issueError" :error="issueError" title="签发失败" />
        <form class="grid gap-3 text-sm sm:grid-cols-2 lg:grid-cols-3" @submit.prevent="issue">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">主体类型</span>
            <select v-model="form.principal_kind" class="select select-sm">
              <option value="ai">AI</option>
              <option value="human">人类</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">主体 ID</span>
            <input v-model="form.principal_id" class="input input-sm" placeholder="agent-claude" required />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示名（可选）</span>
            <input v-model="form.display_name" class="input input-sm" placeholder="Claude Code" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">适配器</span>
            <select v-model="form.adapter" class="select select-sm">
              <option value="mcp">mcp</option>
              <option value="cli">cli</option>
              <option value="ui">ui</option>
              <option value="other">其他…</option>
            </select>
          </label>
          <label v-if="form.adapter === 'other'" class="form-control">
            <span class="mb-1 text-xs text-base-content/60">自定义适配器标识</span>
            <input v-model="form.custom_adapter" class="input input-sm" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">客户端名（可选）</span>
            <input v-model="form.client_name" class="input input-sm" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">档位</span>
            <select v-model="form.tier" class="select select-sm">
              <option v-for="tier in TIERS" :key="tier" :value="tier">{{ label(TIER_LABELS, tier) }}</option>
            </select>
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">有效期</span>
            <select v-model="form.ttl_seconds" class="select select-sm">
              <option v-for="option in TTL_OPTIONS" :key="option.value" :value="option.value">{{ option.text }}</option>
            </select>
          </label>
          <fieldset class="form-control sm:col-span-2 lg:col-span-3">
            <legend class="mb-1 text-xs text-base-content/60">配额（留空表示不限制）</legend>
            <div class="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">每分钟请求</span>
                <input v-model="form.quota_minute" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">每天请求</span>
                <input v-model="form.quota_day" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">批量上限</span>
                <input v-model="form.quota_batch" class="input input-sm" inputmode="numeric" />
              </label>
              <label class="form-control">
                <span class="mb-1 text-xs text-base-content/60">内容字节</span>
                <input v-model="form.quota_bytes" class="input input-sm" inputmode="numeric" />
              </label>
            </div>
          </fieldset>
          <fieldset v-if="outputRoots.items.length > 0" class="form-control sm:col-span-2 lg:col-span-3">
            <legend class="mb-1 text-xs text-base-content/60">初始输出根授权（可选；签发时同时写入授权行）</legend>
            <div class="flex flex-wrap gap-3">
              <label v-for="root in outputRoots.items" :key="root.root_id" class="flex items-center gap-1 text-xs">
                <input v-model="form.output_root_ids" type="checkbox" class="checkbox checkbox-xs" :value="root.root_id" />
                <span class="font-mono break-all">{{ root.path }}</span>
                <span v-if="root.label" class="text-base-content/60">({{ root.label }})</span>
              </label>
            </div>
          </fieldset>
          <div class="sm:col-span-2 lg:col-span-3">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="issuing">
              <span v-if="issuing" class="loading loading-spinner loading-xs"></span>
              签发
            </button>
          </div>
        </form>
      </div>
    </details>

    <ConfirmDialog
      :open="revokeTarget !== null"
      title="撤销会话"
      :message="`撤销后该令牌的所有后续调用立即失败，且不可恢复。确定撤销 ${revokeTarget?.principal.display_name || revokeTarget?.principal.id || ''} 的会话吗？`"
      confirm-label="撤销"
      danger
      :busy="busyId !== null"
      @confirm="revokeConfirmed"
      @cancel="revokeTarget = null"
    />
  </div>
</template>
