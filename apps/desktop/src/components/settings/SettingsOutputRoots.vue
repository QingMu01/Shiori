<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from "vue";

import Badge from "../../components/Badge.vue";
import ConfirmDialog from "../../components/ConfirmDialog.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import PathField from "../../components/PathField.vue";
import { api } from "../../core/api.ts";
import { formatTime } from "../../core/format.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { AddOutputRootParams, ApiError, OutputRootInfo } from "../../core/types.ts";
import { events } from "../../stores/events.ts";
import { notify, notifyError } from "../../stores/notice.ts";
import { loadOutputRoots, outputRoots } from "../../stores/outputRoots.ts";

const addError = ref<ApiError | null>(null);
const deleteTarget = ref<OutputRootInfo | null>(null);
const busy = ref(false);
const form = reactive({ path: "", label: "" });

const loadError = computed(() => outputRoots.error);
const roots = computed(() => outputRoots.items);

async function load(): Promise<void> {
  await loadOutputRoots(true);
}

onMounted(() => {
  void load();
});

watch(
  () => events.outputRoots,
  () => void load(),
);

async function add(): Promise<void> {
  addError.value = null;
  busy.value = true;
  const params: AddOutputRootParams = { path: form.path.trim() };
  if (form.label.trim()) params.label = form.label.trim();
  try {
    const result = await api.adminOutputRootAdd(params, newIdempotencyKey("admin.output_root.add"));
    notify({ kind: "success", title: `已登记导出目录 ${result.root.path}` });
    form.path = "";
    form.label = "";
    await loadOutputRoots(true);
  } catch (caught) {
    addError.value = normalizeError(caught);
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
    await api.adminOutputRootRemove({ root_id: target.root_id }, newIdempotencyKey("admin.output_root.remove"));
    notify({ kind: "success", title: `已移除导出目录 ${target.path}` });
    await loadOutputRoots(true);
  } catch (caught) {
    notifyError("移除导出目录失败", caught);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,22rem)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">已登记的导出目录</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="busy || outputRoots.loading" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          导出只能写入这些素材库之外的目录；目录必须在这里登记，并在“智能体”中授权给对应智能体。
          移除目录不会删除其中已有文件，但会立即撤销所有智能体对它的授权；历史交付记录仍然保留。
        </div>
        <details class="text-xs text-base-content/60">
          <summary class="cursor-pointer select-none">技术细节</summary>
          <p class="mt-1">
            技术名称为输出根（root_id）；数据会话只会看到不透明的 <code class="rounded bg-base-200 px-1">output_root_ids</code>，看不到绝对路径。
          </p>
        </details>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取导出目录失败" />
        <div v-else-if="outputRoots.loading && roots.length === 0" class="loading loading-spinner loading-sm"></div>
        <div v-else class="overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>目录 ID</th>
                <th>目录路径</th>
                <th>标签</th>
                <th>添加时间</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="roots.length === 0">
                <td colspan="5" class="text-base-content/60">还没有导出目录。</td>
              </tr>
              <tr v-for="root in roots" :key="root.root_id">
                <td class="break-all font-mono text-xs">{{ root.root_id }}</td>
                <td class="break-all font-mono text-xs">{{ root.path }}</td>
                <td><Badge v-if="root.label" :text="root.label" tone="ghost" /></td>
                <td class="text-xs whitespace-nowrap">{{ formatTime(root.added_at) }}</td>
                <td>
                  <button type="button" class="btn btn-ghost btn-xs text-error" :disabled="busy" @click="deleteTarget = root">移除</button>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">登记导出目录</h2>
        <form class="flex flex-col gap-2 text-sm" @submit.prevent="add">
          <div class="form-control">
            <span class="mb-1 text-xs text-base-content/60">
              导出目录（已存在、可写的文件夹；不能是文件系统根或符号链接，且不能与素材库目录、运行时目录重叠）
            </span>
            <PathField
              v-model="form.path"
              picker="directory"
              title="选择导出目录"
              placeholder="/home/user/exports"
            />
          </div>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示标签（可选，1–128 字符）</span>
            <input v-model="form.label" class="input input-sm" />
          </label>
          <ErrorNotice v-if="addError" :error="addError" compact />
          <button type="submit" class="btn btn-primary btn-sm self-start" :disabled="busy">
            <span v-if="busy" class="loading loading-spinner loading-xs"></span>
            登记
          </button>
        </form>
      </div>
    </section>

    <ConfirmDialog
      :open="deleteTarget !== null"
      title="移除导出目录"
      :message="`移除 ${deleteTarget?.path ?? ''} 后，所有智能体对它的授权会被立即撤销，新的导出不能再写入该目录；目录中的文件和历史交付记录不会被删除。确定移除吗？`"
      confirm-label="移除"
      danger
      :busy="busy"
      @confirm="removeConfirmed"
      @cancel="deleteTarget = null"
    />
  </div>
</template>
