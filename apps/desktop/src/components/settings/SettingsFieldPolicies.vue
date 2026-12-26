<script setup lang="ts">
import { onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatTime } from "../../core/format.ts";
import { FIELD_LABELS, FIELD_POLICY_MODE_LABELS, SOURCE_KIND_LABELS, label } from "../../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, FieldPolicy } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

interface Draft {
  mode: "open" | "restricted";
  allowed_kinds: string[];
}

const KINDS = ["ai", "human"] as const;

const policies = ref<FieldPolicy[]>([]);
const drafts = reactive<Record<string, Draft>>({});
const loadError = ref<ApiError | null>(null);
const rowErrors = reactive<Record<string, ApiError | null>>({});
const busy = ref(false);

function draftFor(policy: FieldPolicy): Draft {
  return { mode: policy.mode, allowed_kinds: [...policy.allowed_kinds] };
}

async function load(): Promise<void> {
  loadError.value = null;
  try {
    const result = await api.adminFieldPolicyList();
    policies.value = result.policies;
    for (const policy of result.policies) drafts[policy.field] = draftFor(policy);
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
}

/** The allowed list only applies to restricted fields, so it is dropped when a field opens up. */
function changeMode(field: string, event: Event): void {
  const draft = drafts[field];
  if (!draft) return;
  draft.mode = (event.target as HTMLSelectElement).value === "restricted" ? "restricted" : "open";
  if (draft.mode === "open") draft.allowed_kinds = [];
}

function isDirty(policy: FieldPolicy): boolean {
  const draft = drafts[policy.field];
  if (!draft) return false;
  return draft.mode !== policy.mode || draft.allowed_kinds.join(",") !== policy.allowed_kinds.join(",");
}

function toggleKind(field: string, kind: string): void {
  const draft = drafts[field];
  if (!draft) return;
  draft.allowed_kinds = draft.allowed_kinds.includes(kind)
    ? draft.allowed_kinds.filter((item) => item !== kind)
    : [...draft.allowed_kinds, kind];
}

async function save(policy: FieldPolicy): Promise<void> {
  const draft = drafts[policy.field];
  if (!draft) return;
  rowErrors[policy.field] = null;
  busy.value = true;
  try {
    const result = await api.adminFieldPolicySet(
      { field: policy.field, mode: draft.mode, allowed_kinds: draft.allowed_kinds },
      newIdempotencyKey("admin.field_policy.set"),
    );
    policies.value = policies.value.map((item) => (item.field === policy.field ? result : item));
    drafts[policy.field] = draftFor(result);
    notify({ kind: "success", title: `${label(FIELD_LABELS, policy.field)}策略已保存` });
  } catch (caught) {
    rowErrors[policy.field] = normalizeError(caught);
    notifyError("保存字段策略失败", caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void load();
});
</script>

<template>
  <div class="card bg-base-100 shadow-sm">
    <div class="card-body gap-3">
      <div class="flex items-center justify-between">
        <h2 class="card-title text-base">字段策略</h2>
        <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="load">刷新</button>
      </div>
      <div class="text-xs text-base-content/60">
        策略只约束 data 通道上的元数据写入与回退：受限字段只允许列出的主体类型或管理员通道写入；开放字段对所有
        <code class="rounded bg-base-200 px-1">metadata_write</code> 会话开放。
      </div>
      <ErrorNotice v-if="loadError" :error="loadError" title="读取字段策略失败" />
      <div v-else class="overflow-x-auto">
        <table class="table table-sm">
          <thead>
            <tr>
              <th>字段</th>
              <th>当前策略</th>
              <th>模式</th>
              <th>允许的主体类型</th>
              <th>更新时间</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="policy in policies" :key="policy.field">
              <td>{{ label(FIELD_LABELS, policy.field) }}</td>
              <td>
                <Badge :text="label(FIELD_POLICY_MODE_LABELS, policy.mode)" :tone="policy.mode === 'restricted' ? 'error' : 'ghost'" />
                <span v-if="policy.allowed_kinds.length" class="text-xs">{{ policy.allowed_kinds.map((kind) => label(SOURCE_KIND_LABELS, kind)).join("、") }}</span>
              </td>
              <td>
                <select :value="drafts[policy.field]?.mode" class="select select-sm" @change="changeMode(policy.field, $event)">
                  <option value="open">开放</option>
                  <option value="restricted">受限</option>
                </select>
              </td>
              <td>
                <div v-if="drafts[policy.field]?.mode === 'restricted'" class="flex flex-wrap gap-x-3 gap-y-1 text-xs">
                  <label v-for="kind in KINDS" :key="kind" class="flex cursor-pointer items-center gap-1 whitespace-nowrap">
                    <input
                      type="checkbox"
                      class="checkbox checkbox-xs"
                      :checked="drafts[policy.field].allowed_kinds.includes(kind)"
                      @change="toggleKind(policy.field, kind)"
                    />
                    {{ label(SOURCE_KIND_LABELS, kind) }}
                  </label>
                  <span v-if="drafts[policy.field].allowed_kinds.length === 0" class="text-base-content/60">仅管理员通道</span>
                </div>
                <span v-else class="text-xs text-base-content/60">—</span>
              </td>
              <td class="text-xs whitespace-nowrap">{{ formatTime(policy.updated_at) }}</td>
              <td>
                <button type="button" class="btn btn-primary btn-xs" :disabled="busy || !isDirty(policy)" @click="save(policy)">保存</button>
                <ErrorNotice v-if="rowErrors[policy.field]" :error="rowErrors[policy.field]!" compact />
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>
