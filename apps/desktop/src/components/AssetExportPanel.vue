<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";

import Badge from "./Badge.vue";
import ErrorNotice from "./ErrorNotice.vue";
import { api } from "../core/api.ts";
import {
  buildExportParams,
  normalizeExportMode,
  normalizeExportScope,
  parseIdList,
} from "../core/delivery.ts";
import { formatBytes, shortId } from "../core/format.ts";
import {
  ASSET_CLASS_LABELS,
  EXPORT_MODE_LABELS,
  EXPORT_SCOPE_LABELS,
  label,
} from "../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../core/transport.ts";
import type { ApiError, AssetView, ExportScope, ExportSubmitResult } from "../core/types.ts";
import { events } from "../stores/events.ts";
import { openJob } from "../stores/navigation.ts";
import { notify, notifyError } from "../stores/notice.ts";
import { loadOutputRoots, outputRoots } from "../stores/outputRoots.ts";

const props = defineProps<{ asset: AssetView }>();
const emit = defineEmits<{ exported: [result: ExportSubmitResult] }>();

const rootId = ref("");
const assetIdsText = ref(props.asset.asset_id);
const versionId = ref("");
const relativeDir = ref("");
const mode = ref("frames");
const scope = ref<ExportScope>(props.asset.version.sequences.length > 0 ? "sequence" : "all");
const sequence = ref("");
const frameKeys = ref("");
const busy = ref(false);
const error = ref<ApiError | null>(null);
const result = ref<ExportSubmitResult | null>(null);

const parsedIds = computed(() => parseIdList(assetIdsText.value));
const canUseVersion = computed(() => parsedIds.value.length === 1);
const sequenceNames = computed(() => props.asset.version.sequences.map((item) => item.name));

function resetAssetFields(next: AssetView): void {
  assetIdsText.value = next.asset_id;
  versionId.value = "";
  scope.value = next.version.sequences.length > 0 ? "sequence" : "all";
  sequence.value = "";
  frameKeys.value = "";
  result.value = null;
  error.value = null;
}

watch(
  () => props.asset.asset_id,
  () => resetAssetFields(props.asset),
);

watch(
  () => outputRoots.items,
  (roots) => {
    if (!roots.some((root) => root.root_id === rootId.value)) {
      rootId.value = roots[0]?.root_id ?? "";
    }
  },
);

watch(
  () => events.outputRoots,
  () => void loadOutputRoots(true),
);

onMounted(async () => {
  await loadOutputRoots();
  if (!rootId.value) rootId.value = outputRoots.items[0]?.root_id ?? "";
});

async function submit(): Promise<void> {
  error.value = null;
  result.value = null;
  if (!rootId.value) {
    error.value = makeError("invalid_request", "请选择输出根（管理员通道调用 assets.export 必须显式提供 root_id）。", {
      field: "root_id",
      reason: "root_id_required",
    });
    return;
  }
  busy.value = true;
  try {
    const params = buildExportParams({
      rootId: rootId.value,
      relativeDir: relativeDir.value,
      mode: mode.value,
      scope: scope.value,
      sequence: sequence.value,
      frameKeys: frameKeys.value,
      assetIdsText: assetIdsText.value,
      versionId: canUseVersion.value ? versionId.value : "",
    });
    const outcome = await api.assetsExport(params, newIdempotencyKey("assets.export"));
    result.value = outcome;
    emit("exported", outcome);
    notify({
      kind: "success",
      title: `导出任务已排队：${shortId(outcome.job_id)}`,
      detail: `交付 ${shortId(outcome.delivery_id)} → ${outcome.target_relative_path}`,
    });
  } catch (caught) {
    error.value = normalizeError(caught);
    notifyError("提交导出失败", caught);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <details class="rounded border border-base-300 p-2" :open="result !== null || error !== null">
    <summary class="cursor-pointer text-xs font-medium">导出到输出根（assets.export）</summary>
    <form class="mt-2 flex flex-col gap-2 text-xs" @submit.prevent="submit">
      <div class="grid gap-2 sm:grid-cols-2">
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">输出根（管理员通道必须显式选择已登记输出根）</span>
          <div class="flex gap-2">
            <select v-model="rootId" class="select select-xs min-w-0 flex-1">
              <option value="">请选择输出根…</option>
              <option v-for="root in outputRoots.items" :key="root.root_id" :value="root.root_id">
                {{ root.label ? `${root.label} · ` : "" }}{{ root.path }}（#{{ root.root_id.slice(0, 8) }}）
              </option>
            </select>
            <button type="button" class="btn btn-ghost btn-xs" :disabled="outputRoots.loading" @click="loadOutputRoots(true)">刷新</button>
          </div>
          <span v-if="!outputRoots.loading && outputRoots.items.length === 0" class="mt-1 text-warning">
            尚未登记输出根，请到“管理设置 > 输出根”登记后再导出。
          </span>
          <ErrorNotice v-if="outputRoots.error" class="mt-1" :error="outputRoots.error" title="读取输出根失败" compact />
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">相对目录 relative_dir（可选；留空由 Core 生成 shiori-export-&lt;delivery_id&gt;，父目录必须已存在且不得覆盖既有目标）</span>
          <input v-model="relativeDir" class="input input-xs w-full font-mono" placeholder="game-art/exports" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">模式 spec.mode</span>
          <select v-model="mode" class="select select-xs">
            <option value="frames">frames（逐帧 PNG）</option>
            <option value="source_files">source_files（完整源文件）</option>
          </select>
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">选择范围 spec.selection.scope（仅 frames 模式）</span>
          <select v-model="scope" class="select select-xs" :disabled="normalizeExportMode(mode) !== 'frames'">
            <option value="sequence">sequence（按序列）</option>
            <option value="frames">frames（指定帧键）</option>
            <option value="all">all（全部槽位）</option>
          </select>
        </label>
        <label v-if="normalizeExportMode(mode) === 'frames' && normalizeExportScope(scope) === 'sequence'" class="form-control">
          <span class="mb-1 text-base-content/60">序列 sequence（留空使用默认序列）</span>
          <input v-model="sequence" class="input input-xs w-full font-mono" list="export-sequence-names" placeholder="default" />
          <datalist id="export-sequence-names">
            <option v-for="name in sequenceNames" :key="name" :value="name" />
          </datalist>
          <span v-if="sequenceNames.length === 0" class="mt-1 text-warning">当前资产没有序列；按序列导出会被 Core 拒绝。</span>
        </label>
        <label v-if="normalizeExportMode(mode) === 'frames' && normalizeExportScope(scope) === 'frames'" class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">帧键 frame_keys（逗号或换行分隔，顺序即输出顺序，最多 1024 个）</span>
          <textarea v-model="frameKeys" rows="2" class="textarea textarea-xs w-full font-mono" placeholder="f00, f01"></textarea>
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">资产 ID（逗号或换行分隔，1–100 项；已预填当前资产）</span>
          <textarea v-model="assetIdsText" rows="2" class="textarea textarea-xs w-full font-mono"></textarea>
          <span class="mt-1 text-base-content/60">解析到 {{ parsedIds.length }} 个资产 ID。</span>
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">版本 ID version_id（可选；仅单个资产时生效，留空绑定各资产提交时的当前版本）</span>
          <input
            v-model="versionId"
            class="input input-xs w-full font-mono"
            :disabled="!canUseVersion"
            placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
          />
          <span v-if="!canUseVersion && parsedIds.length > 1" class="mt-1 text-base-content/60">
            多资产导出会按各自当前版本绑定，不发送 version_id。
          </span>
        </label>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <button type="submit" class="btn btn-outline btn-sm" :disabled="busy || outputRoots.items.length === 0">
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          提交导出
        </button>
        <span class="text-base-content/60">导出只写输出根，不修改库内资产；任一项失败将全有或全无地中止发布。</span>
      </div>
      <ErrorNotice v-if="error" :error="error" title="导出失败" />
    </form>

    <div v-if="result" class="mt-2 flex flex-col gap-2 rounded bg-base-200 p-2 text-xs">
      <div class="flex flex-wrap items-center gap-2">
        <Badge text="已排队 queued" tone="info" />
        <span>任务 <span class="font-mono">{{ shortId(result.job_id) }}</span></span>
        <button type="button" class="btn btn-primary btn-xs" @click="openJob(result.job_id)">查看任务</button>
        <span>交付 <span class="font-mono" :title="result.delivery_id">{{ shortId(result.delivery_id) }}</span></span>
        <span class="text-base-content/60">root {{ shortId(result.root_id) }}</span>
      </div>
      <div class="break-all font-mono text-base-content/70">
        {{ result.target_relative_path }} · {{ result.processor.id }} v{{ result.processor.version }}
      </div>
      <div class="overflow-x-auto">
        <table class="table table-xs">
          <thead>
            <tr><th>#</th><th>资产</th><th>绑定版本</th><th>类型</th><th>计划输出</th><th>字节</th></tr>
          </thead>
          <tbody>
            <tr v-for="item in result.items" :key="item.index">
              <td>{{ item.index }}</td>
              <td>
                <button type="button" class="link link-hover font-mono" @click="openJob(result.job_id)">{{ shortId(item.asset_id) }}</button>
              </td>
              <td class="font-mono">{{ shortId(item.version_id) }}</td>
              <td>{{ label(ASSET_CLASS_LABELS, item.asset_class) || item.asset_class }}</td>
              <td>{{ item.output_count }}</td>
              <td>{{ item.output_bytes === undefined ? "—" : formatBytes(item.output_bytes) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <div class="text-base-content/60">
        模式 {{ label(EXPORT_MODE_LABELS, normalizeExportMode(mode)) }} · 范围 {{ label(EXPORT_SCOPE_LABELS, normalizeExportScope(scope)) }} ·
        提交成功后可在“任务”页跟踪逐项结果与清单摘要，在下方“交付记录”查看交付状态。
      </div>
    </div>
  </details>
</template>
