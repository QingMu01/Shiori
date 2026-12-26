<script setup lang="ts">
import { onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ConfirmDialog from "../../components/ConfirmDialog.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { useLoader } from "../../composables/useLoader.ts";
import { api } from "../../core/api.ts";
import { formatCents, formatTime } from "../../core/format.ts";
import { TASK_KIND_LABELS, label } from "../../core/labels.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, ProviderInfo, ProviderCapability } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const CAPABILITIES: readonly ProviderCapability[] = [
  "semantic_analysis",
  "text_embedding",
  "visual_embedding",
  "ocr",
  "multimodal_rerank",
];

const loader = useLoader();
const providers = ref<ProviderInfo[]>([]);
const editingId = ref<string | null>(null);
const deleteTarget = ref<ProviderInfo | null>(null);
const formError = ref<ApiError | null>(null);
const busy = ref(false);

const form = reactive({
  provider_id: "",
  kind: "http_json",
  endpoint: "",
  model: "",
  version: "",
  capabilities: [] as ProviderCapability[],
  cost_cents_per_call: "0",
  api_key_env: "",
  enabled: true,
});

function resetForm(): void {
  editingId.value = null;
  formError.value = null;
  Object.assign(form, {
    provider_id: "",
    kind: "http_json",
    endpoint: "",
    model: "",
    version: "",
    capabilities: [],
    cost_cents_per_call: "0",
    api_key_env: "",
    enabled: true,
  });
}

async function load(): Promise<void> {
  const outcome = await loader.run(() => api.adminProviderList());
  if (outcome) providers.value = outcome.providers;
}

function toggleCapability(capability: ProviderCapability): void {
  // Capability rules (e.g. rerank needs visual embedding) are Core's to enforce.
  form.capabilities = form.capabilities.includes(capability)
    ? form.capabilities.filter((item) => item !== capability)
    : [...form.capabilities, capability];
}

function edit(provider: ProviderInfo): void {
  editingId.value = provider.provider_id;
  formError.value = null;
  Object.assign(form, {
    provider_id: provider.provider_id,
    kind: provider.kind,
    endpoint: provider.endpoint,
    model: provider.model,
    version: provider.version,
    capabilities: [...provider.capabilities] as ProviderCapability[],
    cost_cents_per_call: String(provider.cost_cents_per_call),
    api_key_env: provider.api_key_env ?? "",
    enabled: provider.enabled,
  });
}

async function save(): Promise<void> {
  formError.value = null;
  busy.value = true;
  try {
    const result = await api.adminProviderSet(
      {
        provider_id: form.provider_id.trim(),
        kind: form.kind,
        endpoint: form.endpoint.trim(),
        model: form.model.trim(),
        version: form.version.trim(),
        capabilities: form.capabilities,
        cost_cents_per_call: form.cost_cents_per_call.trim() === "" ? 0 : Number(form.cost_cents_per_call),
        // Only the environment variable name is ever sent; the secret stays in Core's environment.
        ...(form.api_key_env.trim() ? { api_key_env: form.api_key_env.trim() } : {}),
        enabled: form.enabled,
      },
      newIdempotencyKey("admin.analysis.provider.set"),
    );
    notify({ kind: "success", title: `已保存提供方 ${result.provider.provider_id}` });
    resetForm();
    await load();
  } catch (caught) {
    formError.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

async function removeConfirmed(): Promise<void> {
  const target = deleteTarget.value;
  deleteTarget.value = null;
  if (!target) return;
  busy.value = true;
  try {
    await api.adminProviderRemove({ provider_id: target.provider_id }, newIdempotencyKey("admin.analysis.provider.remove"));
    notify({ kind: "success", title: `已移除提供方 ${target.provider_id}（已有派生结果保留）` });
    if (editingId.value === target.provider_id) resetForm();
    await load();
  } catch (caught) {
    notifyError("移除提供方失败", caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void load();
});
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,24rem)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">模型提供方</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="loader.loading.value" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          模型分析需要先在这里登记本机或内网的模型服务。Core 只保存 API 密钥的环境变量名
          <code class="rounded bg-base-200 px-1">api_key_env</code>，调用时才读取变量值；密钥本身不会进入素材库、日志或这个界面。
        </div>
        <ErrorNotice v-if="loader.error.value" :error="loader.error.value" title="读取提供方失败" />
        <div v-if="providers.length === 0 && !loader.loading.value" class="text-sm text-base-content/60">还没有配置模型提供方。</div>
        <div v-else class="overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>ID</th>
                <th>端点 / 模型</th>
                <th>能力</th>
                <th>费用</th>
                <th>密钥变量</th>
                <th>状态</th>
                <th>更新时间</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="provider in providers" :key="provider.provider_id" :class="{ 'bg-base-200': provider.provider_id === editingId }">
                <td class="font-mono text-xs">{{ provider.provider_id }}</td>
                <td class="text-xs">
                  <div class="break-all font-mono">{{ provider.endpoint }}</div>
                  <div>{{ provider.model }} · {{ provider.version }} · {{ provider.kind }}</div>
                </td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <Badge v-for="capability in provider.capabilities" :key="capability" :text="label(TASK_KIND_LABELS, capability)" tone="ghost" />
                  </div>
                </td>
                <td class="text-xs whitespace-nowrap">{{ formatCents(provider.cost_cents_per_call) }}/次</td>
                <td class="font-mono text-xs">{{ provider.api_key_env ?? "—" }}</td>
                <td><Badge :text="provider.enabled ? '已启用' : '已禁用'" :tone="provider.enabled ? 'success' : 'ghost'" /></td>
                <td class="text-xs whitespace-nowrap">{{ formatTime(provider.updated_at) }}</td>
                <td>
                  <div class="flex gap-1">
                    <button type="button" class="btn btn-ghost btn-xs" @click="edit(provider)">编辑</button>
                    <button type="button" class="btn btn-ghost btn-xs text-error" @click="deleteTarget = provider">移除</button>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">{{ editingId ? `编辑模型提供方 ${editingId}` : "新增模型提供方" }}</h2>
        <form class="flex flex-col gap-2 text-sm" @submit.prevent="save">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">提供方 ID（唯一名称，保存后不可修改）</span>
            <input v-model="form.provider_id" class="input input-sm font-mono" :disabled="editingId !== null" placeholder="local-vlm" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">类型</span>
            <input :value="form.kind" class="input input-sm" readonly />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">服务地址（仅 http://，本机或内网服务）</span>
            <input v-model="form.endpoint" class="input input-sm font-mono" placeholder="http://127.0.0.1:8080/v1" />
          </label>
          <div class="grid grid-cols-2 gap-2">
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">模型</span>
              <input v-model="form.model" class="input input-sm" />
            </label>
            <label class="form-control">
              <span class="mb-1 text-xs text-base-content/60">版本</span>
              <input v-model="form.version" class="input input-sm" />
            </label>
          </div>
          <fieldset class="form-control">
            <legend class="mb-1 text-xs text-base-content/60">能力（多模态重排需与视觉向量一起声明）</legend>
            <div class="flex flex-col gap-1">
              <label v-for="capability in CAPABILITIES" :key="capability" class="flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  class="checkbox checkbox-xs"
                  :checked="form.capabilities.includes(capability)"
                  @change="toggleCapability(capability)"
                />
                {{ label(TASK_KIND_LABELS, capability) }}
              </label>
            </div>
          </fieldset>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">每次调用费用（分）</span>
            <input v-model="form.cost_cents_per_call" class="input input-sm" inputmode="numeric" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">API 密钥的环境变量名（例如 SHIORI_PROVIDER_KEY；不要填写密钥值）</span>
            <input v-model="form.api_key_env" class="input input-sm font-mono" pattern="[A-Za-z_][A-Za-z0-9_]*" />
          </label>          <label class="flex items-center gap-2">
            <input v-model="form.enabled" type="checkbox" class="checkbox checkbox-xs" />
            启用
          </label>
          <ErrorNotice v-if="formError" :error="formError" title="保存提供方失败" compact />
          <div class="flex gap-2">
            <button type="submit" class="btn btn-primary btn-sm" :disabled="busy">保存</button>
            <button v-if="editingId" type="button" class="btn btn-ghost btn-sm" :disabled="busy" @click="resetForm">取消编辑</button>
          </div>
        </form>
      </div>
    </section>

    <ConfirmDialog
      :open="deleteTarget !== null"
      title="移除提供方"
      :message="`移除后引用 ${deleteTarget?.provider_id ?? ''} 的策略会等待“缺少提供方”，已有派生结果保留但不再可复用。确定移除吗？`"
      confirm-label="移除"
      danger
      :busy="busy"
      @confirm="removeConfirmed"
      @cancel="deleteTarget = null"
    />
  </div>
</template>
