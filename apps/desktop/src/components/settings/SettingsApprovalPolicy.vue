<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";

import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import {
  approvalPolicyDirty,
  approvalPolicyFormFrom,
  buildApprovalPolicyPatch,
  type ApprovalPolicyForm,
} from "../../core/approval.ts";
import { formatTime } from "../../core/format.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, ApprovalPolicy } from "../../core/types/index.ts";
import { notify } from "../../stores/notice.ts";

const policy = ref<ApprovalPolicy | null>(null);
const loadError = ref<ApiError | null>(null);
const saveError = ref<ApiError | null>(null);
const busy = ref(false);
const form = reactive<ApprovalPolicyForm>({
  bulk_delete_threshold: "",
  approval_ttl_seconds: "",
  restricted_field_approval: true,
  max_pending_per_session: "",
});

const dirty = computed(() => (policy.value ? approvalPolicyDirty(form, policy.value) : false));

async function load(): Promise<void> {
  loadError.value = null;
  try {
    const result = await api.adminApprovalPolicyGet();
    policy.value = result;
    Object.assign(form, approvalPolicyFormFrom(result));
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
}

async function save(): Promise<void> {
  const current = policy.value;
  if (!current) return;
  saveError.value = null;
  const built = buildApprovalPolicyPatch(form, current);
  if (built.error) {
    saveError.value = makeError("invalid_request", built.error.message, {
      field: built.error.field,
      reason: built.error.reason,
    });
    return;
  }
  if (Object.keys(built.params).length === 0) return;
  busy.value = true;
  try {
    const result = await api.adminApprovalPolicySet(built.params, newIdempotencyKey("admin.approval.policy.set"));
    policy.value = result;
    Object.assign(form, approvalPolicyFormFrom(result));
    saveError.value = null;
    notify({ kind: "success", title: "审批策略已保存" });
  } catch (caught) {
    saveError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void load();
});
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,20rem)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">审批策略</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          仅约束数据会话的自动审批行为；管理员直接调用管理方法不受阈值限制但仍写审计。策略变化对有实际修改的保存写审计。
        </div>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取审批策略失败" />
        <template v-else-if="policy">
          <div class="grid gap-x-6 gap-y-1 text-xs sm:grid-cols-2">
            <div class="contents">
              <span class="text-base-content/60">最近更新</span>
              <span>{{ policy.updated_at ? formatTime(policy.updated_at) : "默认值（未修改）" }}</span>
            </div>
          </div>
          <form class="grid gap-3 text-sm sm:grid-cols-2" @submit.prevent="save">
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">批量删除阈值 <code class="rounded bg-base-200 px-1">bulk_delete_threshold</code>（0–1000，超过需审批）</span>
              <input v-model="form.bulk_delete_threshold" class="input input-sm" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">审批有效期 <code class="rounded bg-base-200 px-1">approval_ttl_seconds</code>（60–86400 秒）</span>
              <input v-model="form.approval_ttl_seconds" class="input input-sm" inputmode="numeric" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">每请求者待审上限 <code class="rounded bg-base-200 px-1">max_pending_per_session</code>（1–100）</span>
              <input v-model="form.max_pending_per_session" class="input input-sm" inputmode="numeric" />
            </label>
            <label class="flex items-start gap-2 pt-5 text-sm">
              <input v-model="form.restricted_field_approval" type="checkbox" class="checkbox checkbox-sm mt-0.5" />
              <span>
                受限字段写入自动创建审批（<code class="rounded bg-base-200 px-1">restricted_field_approval</code>）
                <span class="block text-xs text-base-content/60">关闭后受限字段写入直接拒绝、不创建审批请求。</span>
              </span>
            </label>
            <div class="flex items-center gap-3 sm:col-span-2">
              <button type="submit" class="btn btn-primary btn-sm" :disabled="busy || !dirty">保存策略</button>
              <span v-if="!dirty" class="text-xs text-base-content/60">没有未保存的修改</span>
            </div>
            <div class="sm:col-span-2">
              <ErrorNotice v-if="saveError" :error="saveError" title="保存审批策略失败" compact />
            </div>
          </form>
        </template>
        <div v-else class="loading loading-spinner loading-sm"></div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 text-xs text-base-content/70">
        <h2 class="card-title text-base">策略说明</h2>
        <p>
          批量移入回收站会按当前状态模拟后计数；超过
          <code class="rounded bg-base-200 px-1">bulk_delete_threshold</code> 的数据会话请求需要审批，批准后携带
          <code class="rounded bg-base-200 px-1">approval_id</code> 重发同一请求。
        </p>
        <p>
          受限字段写入在策略开启时会为失败条目创建单项审批；审批只放行绑定的动作与参数，并在成功后一次性消耗。
        </p>
        <p>
          审批的批准、执行、撤销与查看请到“待处理 > 审批”；执行前 Core 会重新核对目标会话、资源版本与状态快照。
        </p>
      </div>
    </section>
  </div>
</template>
