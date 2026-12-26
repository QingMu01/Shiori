<script setup lang="ts">
import { onMounted, ref } from "vue";

import Badge from "../ui/Badge.vue";
import EmptyState from "../ui/EmptyState.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { formatTime, shortId } from "../../core/format.ts";
import {
  hubCoverageSummary,
  hubLibraryTitle,
  hubSearchNoteLabel,
  hubSourceLabel,
  listHubLibraries,
  searchHub,
  type HubSearchResult,
  type HubStatusResult,
} from "../../core/shell/hub.ts";
import { makeError, normalizeError } from "../../core/transport.ts";
import type { ApiError } from "../../core/types/index.ts";

const status = ref<HubStatusResult | null>(null);
const statusLoading = ref(false);
const statusError = ref<ApiError | null>(null);
const selectedLibraries = ref<string[]>([]);

const query = ref("");
const limit = ref(10);
const result = ref<HubSearchResult | null>(null);
const searching = ref(false);
const searchError = ref<ApiError | null>(null);

async function loadLibraries(): Promise<void> {
  statusLoading.value = true;
  statusError.value = null;
  try {
    const next = await listHubLibraries();
    status.value = next;
    const aliases = new Set(next.libraries.map((library) => library.alias));
    selectedLibraries.value = selectedLibraries.value.filter((alias) => aliases.has(alias));
  } catch (caught) {
    statusError.value = normalizeError(caught);
  } finally {
    statusLoading.value = false;
  }
}

function toggleLibrary(alias: string): void {
  if (selectedLibraries.value.includes(alias)) {
    selectedLibraries.value = selectedLibraries.value.filter((item) => item !== alias);
  } else {
    selectedLibraries.value = [...selectedLibraries.value, alias];
  }
}

async function runSearch(): Promise<void> {
  const trimmed = query.value.trim();
  if (!trimmed) {
    searchError.value = makeError("invalid_request", "请填写跨库检索关键词。", {
      field: "query",
      reason: "missing_field",
    });
    return;
  }
  searching.value = true;
  searchError.value = null;
  try {
    result.value = await searchHub({
      query: trimmed,
      libraries: selectedLibraries.value.length > 0 ? selectedLibraries.value : undefined,
      limit: limit.value,
    });
  } catch (caught) {
    searchError.value = normalizeError(caught);
  } finally {
    searching.value = false;
  }
}

onMounted(() => {
  void loadLibraries();
});
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <div class="flex flex-wrap items-start justify-between gap-2">
          <div class="min-w-0">
            <h2 class="card-title text-base">多库协调（只读）</h2>
            <p class="text-xs text-base-content/70">
              读取 Shiori Hub 的库注册表与在线状态，并对已注册库执行跨库检索。各库仍由自己的 Core 校验权限、生命周期和查询召回；跨库移动与库注册请在终端使用
              <code class="font-mono">shiori hub</code> 命令。
            </p>
          </div>
          <button
            type="button"
            class="btn btn-sm btn-outline"
            :disabled="statusLoading"
            @click="loadLibraries"
          >
            {{ statusLoading ? "刷新中…" : "刷新" }}
          </button>
        </div>
        <div v-if="status" class="text-xs text-base-content/60">
          Hub 状态目录：<code class="font-mono">{{ status.hub_dir }}</code>
        </div>
        <ErrorNotice v-if="statusError" :error="statusError" title="无法读取多库状态" />
      </div>
    </section>

    <section class="card min-w-0 bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 class="text-sm font-semibold">已注册素材库</h3>
          <span class="text-xs text-base-content/60">
            {{ status ? `${status.libraries.length} 个库` : "—" }}
          </span>
        </div>
        <EmptyState
          v-if="status && status.libraries.length === 0 && !statusLoading"
          title="尚未注册多库"
          description="在终端运行 shiori hub library add --alias <别名> --library <库目录> --runtime-dir <运行时目录> 注册正在运行的库，然后刷新。"
        />
        <div v-else class="min-w-0 overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th scope="col" class="w-10">检索</th>
                <th scope="col">别名 / 名称</th>
                <th scope="col">状态</th>
                <th scope="col">库 ID</th>
                <th scope="col">Schema</th>
                <th scope="col">权重</th>
                <th scope="col">运行时目录</th>
                <th scope="col">注册时间</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="library in status?.libraries ?? []" :key="library.alias">
                <td>
                  <input
                    type="checkbox"
                    class="checkbox checkbox-xs"
                    :checked="selectedLibraries.includes(library.alias)"
                    :aria-label="`检索时包含 ${library.alias}`"
                    @change="toggleLibrary(library.alias)"
                  />
                </td>
                <td class="min-w-40">
                  <div class="font-medium">{{ hubLibraryTitle(library) }}</div>
                  <div class="text-xs text-base-content/60">{{ library.library_dir }}</div>
                </td>
                <td>
                  <Badge
                    :text="library.online ? '在线' : '离线'"
                    :tone="library.online ? 'success' : 'error'"
                  />
                  <div
                    v-if="library.online && library.matches_registration === false"
                    class="mt-1 text-xs text-error"
                  >
                    库身份不匹配
                  </div>
                  <div v-if="!library.online && library.error" class="mt-1 max-w-48 text-xs text-base-content/60">
                    {{ library.error }}
                  </div>
                </td>
                <td class="font-mono text-xs">{{ shortId(library.library_id) }}</td>
                <td>{{ library.schema_version ? `v${library.schema_version}` : "—" }}</td>
                <td>{{ library.weight }}</td>
                <td class="max-w-56 truncate font-mono text-xs" :title="library.runtime_dir">
                  {{ library.runtime_dir }}
                </td>
                <td class="whitespace-nowrap text-xs">{{ formatTime(library.added_at) }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="text-xs text-base-content/60">
          未勾选任何库时检索全部已注册库；离线库会在结果覆盖说明中标注，不影响其他在线库。
        </div>
      </div>
    </section>

    <section class="card min-w-0 bg-base-100 shadow-sm">
      <div class="card-body gap-3 py-3">
        <h3 class="text-sm font-semibold">跨库检索（结果标注来源库）</h3>
        <form class="flex min-w-0 flex-wrap items-end gap-2" @submit.prevent="runSearch">
          <label class="flex min-w-48 flex-1 flex-col gap-1 text-xs">
            <span class="text-base-content/70">查询</span>
            <input
              v-model="query"
              type="search"
              class="input input-sm input-bordered w-full"
              placeholder="描述要找的素材"
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span class="text-base-content/70">结果上限</span>
            <select v-model.number="limit" class="select select-sm select-bordered">
              <option :value="10">10</option>
              <option :value="20">20</option>
              <option :value="50">50</option>
            </select>
          </label>
          <button type="submit" class="btn btn-sm btn-primary" :disabled="searching">
            {{ searching ? "检索中…" : "跨库检索" }}
          </button>
        </form>
        <ErrorNotice v-if="searchError" :error="searchError" title="跨库检索失败" />

        <template v-if="result">
          <div class="flex flex-wrap items-center gap-2 text-xs">
            <Badge
              :text="hubCoverageSummary(result.coverage)"
              :tone="result.coverage.partial ? 'warning' : 'success'"
            />
            <Badge v-if="result.truncated" text="结果被截断" tone="warning" />
            <span v-for="note in result.notes" :key="note" class="text-base-content/60">
              {{ hubSearchNoteLabel(note) }}
            </span>
          </div>
          <div
            v-for="library in result.coverage.libraries.filter((item) => !item.online)"
            :key="library.library_id"
            class="rounded-box border border-warning/40 bg-warning/5 px-3 py-2 text-xs"
          >
            离线库 {{ hubLibraryTitle({ alias: library.library_alias, name: library.library_name }) }}：
            {{ library.error ?? library.error_code ?? "不可用" }}
          </div>
          <EmptyState
            v-if="result.items.length === 0"
            title="没有找到匹配素材"
            description="检查离线库覆盖说明，或调整查询词后重试。"
          />
          <div v-else class="flex min-w-0 flex-col gap-2">
            <article
              v-for="item in result.items"
              :key="`${item.library_id}:${item.asset_id}:${item.version_id}`"
              class="min-w-0 rounded-box border border-base-300 p-3"
            >
              <div class="flex min-w-0 flex-wrap items-center gap-2">
                <span class="text-xs font-mono text-base-content/60">#{{ item.rank }}</span>
                <Badge :text="hubSourceLabel(item)" tone="primary" />
                <span class="min-w-0 flex-1 truncate text-sm font-medium">
                  {{ item.title || item.asset_id }}
                </span>
                <span class="text-xs text-base-content/60">
                  {{ item.library_alias }} · {{ shortId(item.asset_id) }} · v{{ shortId(item.version_id) }}
                </span>
                <span class="badge badge-ghost badge-sm font-mono">score {{ item.score.toFixed(4) }}</span>
              </div>
              <p v-if="item.summary" class="mt-1 line-clamp-2 text-xs text-base-content/70">
                {{ item.summary }}
              </p>
              <div class="mt-1 flex flex-wrap items-center gap-1 text-xs text-base-content/60">
                <span v-if="item.facts?.source_width && item.facts?.source_height">
                  {{ item.facts.source_width }}×{{ item.facts.source_height }}
                </span>
                <span v-for="tag in item.tags ?? []" :key="tag" class="badge badge-outline badge-xs">
                  {{ tag }}
                </span>
                <Badge v-if="item.shared_version_id" text="共享版本来源" tone="info" />
                <Badge
                  v-if="item.duplicate_sources.length > 0"
                  :text="`另有 ${item.duplicate_sources.length} 个同内容来源`"
                  tone="neutral"
                />
              </div>
              <ul
                v-if="item.duplicate_sources.length > 0"
                class="mt-1 flex flex-col gap-0.5 text-xs text-base-content/70"
              >
                <li v-for="duplicate in item.duplicate_sources" :key="`${duplicate.library_id}:${duplicate.asset_id}`">
                  来源库 {{ hubSourceLabel(duplicate) }}：{{ duplicate.title || duplicate.asset_id }}
                  （库内排名 {{ duplicate.rank }}，score {{ duplicate.score.toFixed(4) }}）
                </li>
              </ul>
            </article>
          </div>
          <div class="text-xs text-base-content/60">
            结果按各库排名 RRF 合并并按内容指纹去重；预览与内容读取仍回到来源库，可用
            <code class="font-mono">shiori hub asset/preview/content</code> 或切换到对应素材库查看。
          </div>
        </template>
      </div>
    </section>
  </div>
</template>
