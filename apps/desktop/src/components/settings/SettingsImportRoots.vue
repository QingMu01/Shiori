<script setup lang="ts">
import { onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ConfirmDialog from "../../components/ConfirmDialog.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import PathField from "../../components/PathField.vue";
import { api } from "../../core/api.ts";
import { formatTime } from "../../core/format.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, ImportRootInfo } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const roots = ref<ImportRootInfo[]>([]);
const loadError = ref<ApiError | null>(null);
const addError = ref<ApiError | null>(null);
const deleteTarget = ref<ImportRootInfo | null>(null);
const busy = ref(false);
const form = reactive({ path: "", label: "" });

async function load(): Promise<void> {
  loadError.value = null;
  try {
    const result = await api.adminImportRootList();
    roots.value = result.roots;
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
}

async function add(): Promise<void> {
  addError.value = null;
  busy.value = true;
  const params: Record<string, unknown> = { path: form.path.trim() };
  if (form.label.trim()) params.label = form.label.trim();
  try {
    const result = await api.adminImportRootAdd(params, newIdempotencyKey("admin.import_root.add"));
    notify({ kind: "success", title: `已添加导入根目录 ${result.root.path}` });
    form.path = "";
    form.label = "";
    await load();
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
    await api.adminImportRootRemove({ root_id: target.root_id }, newIdempotencyKey("admin.import_root.remove"));
    notify({ kind: "success", title: `已移除导入根目录 ${target.path}` });
    await load();
  } catch (caught) {
    notifyError("移除导入根目录失败", caught);
  } finally {
    busy.value = false;
  }
}

onMounted(() => {
  void load();
});
</script>

<template>
  <div class="grid gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,22rem)]">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <div class="flex items-center justify-between">
          <h2 class="card-title text-base">已登记的导入根目录</h2>
          <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          只有脚本或 AI 直接按路径引用本机文件时才需要这里：导入只能引用这些白名单目录内的文件。桌面导入向导通过受控上传选择文件，通常不需要登记。
          移除目录不会删除已入库的素材，但未提交的导入草稿此后会逐项失败。
        </div>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取导入根目录失败" />
        <div v-else class="overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>目录路径</th>
                <th>标签</th>
                <th>添加时间</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              <tr v-if="roots.length === 0">
                <td colspan="4" class="text-base-content/60">还没有导入根目录。</td>
              </tr>
              <tr v-for="root in roots" :key="root.root_id">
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
        <h2 class="card-title text-base">添加导入根目录</h2>
        <form class="flex flex-col gap-2 text-sm" @submit.prevent="add">
          <div class="form-control">
            <span class="mb-1 text-xs text-base-content/60">
              目录路径（已存在、可读的文件夹，不能与素材库目录或运行时目录重叠）
            </span>
            <PathField
              v-model="form.path"
              picker="directory"
              title="选择导入根目录"
              placeholder="/home/user/samples"
            />
          </div>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">显示标签（可选）</span>
            <input v-model="form.label" class="input input-sm" />
          </label>
          <ErrorNotice v-if="addError" :error="addError" compact />
          <button type="submit" class="btn btn-primary btn-sm self-start" :disabled="busy">添加</button>
        </form>
      </div>
    </section>

    <ConfirmDialog
      :open="deleteTarget !== null"
      title="移除导入根目录"
      :message="`移除 ${deleteTarget?.path ?? ''} 后，新的导入将无法引用该目录；已入库素材不受影响。确定移除吗？`"
      confirm-label="移除"
      danger
      :busy="busy"
      @confirm="removeConfirmed"
      @cancel="deleteTarget = null"
    />
  </div>
</template>
