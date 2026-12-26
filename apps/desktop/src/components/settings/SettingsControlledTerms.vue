<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";

import Badge from "../../components/Badge.vue";
import ErrorNotice from "../../components/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { splitLines } from "../../core/format.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, ControlledTerm } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const terms = ref<ControlledTerm[]>([]);
// Edited alias text per canonical name, one alias per line.
const aliasText = reactive<Record<string, string>>({});
const loadError = ref<ApiError | null>(null);
const saveErrors = reactive<Record<string, ApiError | null>>({});
const busy = ref(false);
const search = ref("");
const adding = reactive({ canonical: "", aliases: "" });
const addError = ref<ApiError | null>(null);

function aliasesOf(term: ControlledTerm): string {
  return term.aliases.join("\n");
}

async function load(): Promise<void> {
  loadError.value = null;
  try {
    const result = await api.adminControlledTermsList();
    terms.value = result.terms;
    for (const term of result.terms) aliasText[term.canonical] = aliasesOf(term);
  } catch (caught) {
    loadError.value = normalizeError(caught);
  }
}

const visible = computed(() => {
  const needle = search.value.trim().toLowerCase();
  if (!needle) return terms.value;
  return terms.value.filter(
    (term) => term.canonical.toLowerCase().includes(needle) || term.aliases.some((alias) => alias.toLowerCase().includes(needle)),
  );
});

function isDirty(term: ControlledTerm): boolean {
  return (aliasText[term.canonical] ?? "") !== aliasesOf(term);
}

async function setTerm(canonical: string, aliases: string): Promise<boolean> {
  const result = await api.adminControlledTermsSet(
    { canonical, aliases: splitLines(aliases) },
    newIdempotencyKey("admin.controlled_terms.set"),
  );
  notify({ kind: "success", title: `已保存受控词 ${result.term.canonical}` });
  return true;
}

async function save(term: ControlledTerm): Promise<void> {
  saveErrors[term.canonical] = null;
  busy.value = true;
  try {
    if (await setTerm(term.canonical, aliasText[term.canonical] ?? "")) await load();
  } catch (caught) {
    saveErrors[term.canonical] = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

async function add(): Promise<void> {
  addError.value = null;
  busy.value = true;
  try {
    if (await setTerm(adding.canonical, adding.aliases)) {
      adding.canonical = "";
      adding.aliases = "";
      await load();
    }
  } catch (caught) {
    addError.value = normalizeError(caught);
    notifyError("新增受控词失败", caught);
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
        <h2 class="card-title text-base">受控词表</h2>
        <div class="flex flex-wrap items-center gap-2">
          <input v-model="search" class="input input-sm min-w-0 flex-1 sm:max-w-xs" placeholder="搜索规范名或别名" />
          <button type="button" class="btn btn-ghost btn-xs" :disabled="busy" @click="load">刷新</button>
        </div>
        <div class="text-xs text-base-content/60">
          标签写入、检索与自动晋升都按别名（ASCII 大小写不敏感）归一化到规范名；修改后 Core 会重建搜索文档。受控词表不提供删除。
        </div>
        <ErrorNotice v-if="loadError" :error="loadError" title="读取受控词表失败" />
        <div v-else class="flex flex-col gap-2">
          <div v-for="term in visible" :key="term.canonical" class="rounded border border-base-300 p-2 text-sm">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-medium">{{ term.canonical }}</span>
              <Badge :text="`${term.aliases.length} 个别名`" tone="ghost" />
              <button type="button" class="btn btn-primary btn-xs ml-auto" :disabled="busy || !isDirty(term)" @click="save(term)">保存别名</button>
            </div>
            <textarea v-model="aliasText[term.canonical]" class="textarea textarea-sm mt-1 font-mono" rows="2" />
            <ErrorNotice v-if="saveErrors[term.canonical]" :error="saveErrors[term.canonical]!" compact />
          </div>
          <div v-if="visible.length === 0" class="text-sm text-base-content/60">没有匹配的受控词。</div>
        </div>
      </div>
    </section>

    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3">
        <h2 class="card-title text-base">新增受控词</h2>
        <form class="flex flex-col gap-2 text-sm" @submit.prevent="add">
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">规范名称</span>
            <input v-model="adding.canonical" class="input input-sm" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-xs text-base-content/60">别名（每行一个）</span>
            <textarea v-model="adding.aliases" class="textarea textarea-sm font-mono" rows="4" />
          </label>
          <div class="text-xs text-base-content/60">规范名已存在时整体替换其别名列表。</div>
          <ErrorNotice v-if="addError" :error="addError" compact />
          <button type="submit" class="btn btn-primary btn-sm self-start" :disabled="busy">保存</button>
        </form>
      </div>
    </section>
  </div>
</template>
