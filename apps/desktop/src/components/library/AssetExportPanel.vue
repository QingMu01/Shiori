<script setup lang="ts">
import { computed, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import PathField from "../ui/PathField.vue";
import { api } from "../../core/api.ts";
import {
  buildExportParams,
  normalizeExportMode,
  normalizeExportScope,
  parseIdList,
} from "../../core/delivery.ts";
import { formatBytes, shortId } from "../../core/format.ts";
import {
  ASSET_CLASS_LABELS,
  EXPORT_MODE_LABELS,
  EXPORT_SCOPE_LABELS,
  label,
} from "../../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, AssetView, ExportScope, ExportSubmitResult } from "../../core/types/index.ts";
import { openJob } from "../../stores/navigation.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView }>();
const emit = defineEmits<{ exported: [result: ExportSubmitResult] }>();

const targetDir = ref("");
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

async function submit(): Promise<void> {
  error.value = null;
  result.value = null;
  if (!targetDir.value.trim()) {
    error.value = makeError("invalid_request", "请填写导出目标目录（不能是素材库目录或运行时目录）。", {
      field: "target_dir",
      reason: "missing_field",
    });
    return;
  }
  busy.value = true;
  try {
    const params = buildExportParams({
      targetDir: targetDir.value,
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
      detail: `交付 ${shortId(outcome.delivery_id)} → ${outcome.target_path}`,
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
    <summary class="cursor-pointer text-xs font-medium">导出到目录（assets.export）</summary>
    <form class="mt-2 flex flex-col gap-2 text-xs" @submit.prevent="submit">
      <div class="grid gap-2 sm:grid-cols-2">
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-base-content/60">目标目录 target_dir（已存在的绝对路径；Core 会在其中创建新的导出子目录，不能位于素材库或运行时目录内）</span>
          <PathField
            v-model="targetDir"
            picker="directory"
            title="选择导出目标目录"
            placeholder="/path/to/project/Assets"
          />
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
        <button type="submit" class="btn btn-outline btn-sm" :disabled="busy || !targetDir.trim()">
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          提交导出
        </button>
        <span class="text-base-content/60">导出只写目标目录，不修改库内资产；目标不能位于素材库/运行时目录内；任一项失败将全有或全无地中止发布。</span>
      </div>
      <ErrorNotice v-if="error" :error="error" title="导出失败" />
    </form>

    <div v-if="result" class="mt-2 flex flex-col gap-2 rounded bg-base-200 p-2 text-xs">
      <div class="flex flex-wrap items-center gap-2">
        <Badge text="已排队 queued" tone="info" />
        <span>任务 <span class="font-mono">{{ shortId(result.job_id) }}</span></span>
        <button type="button" class="btn btn-primary btn-xs" @click="openJob(result.job_id)">查看任务</button>
        <span>交付 <span class="font-mono" :title="result.delivery_id">{{ shortId(result.delivery_id) }}</span></span>
      </div>
      <div class="break-all font-mono text-base-content/70">
        {{ result.target_path }} · {{ result.processor.id }} v{{ result.processor.version }}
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
