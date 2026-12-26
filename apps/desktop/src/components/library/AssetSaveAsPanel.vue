<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import {
  buildSaveAsParams,
  emptySaveAsMetadataForm,
  type SaveAsMetadataForm,
  type TimingMode,
} from "../../core/delivery.ts";
import { shortId } from "../../core/format.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, AssetView, SaveAsSubmitResult } from "../../core/types/index.ts";
import { openJob } from "../../stores/navigation.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView }>();

const assetId = ref(props.asset.asset_id);
const versionId = ref("");
const scope = ref(props.asset.version.sequences.length > 0 ? "sequence" : "all");
const sequence = ref("");
const frameKeys = ref("");
const timingMode = ref("inherit");
const fps = ref("");
const durations = ref("");
function defaultSequenceLoop(asset: AssetView): boolean {
  const version = asset.version;
  const fallback = version.sequences.find((item) => item.name === version.default_sequence) ?? version.sequences[0];
  return fallback?.loop ?? false;
}
const loop = ref(defaultSequenceLoop(props.asset));
const pivotX = ref("");
const pivotY = ref("");
const placement = ref("/");
const metadata = reactive<SaveAsMetadataForm>(emptySaveAsMetadataForm());
const deliveryId = ref("");
const deliveryItemIndex = ref("");
const busy = ref(false);
const error = ref<ApiError | null>(null);
const result = ref<SaveAsSubmitResult | null>(null);

const sequences = computed(() => props.asset.version.sequences);

function reset(next: AssetView): void {
  assetId.value = next.asset_id;
  versionId.value = "";
  scope.value = next.version.sequences.length > 0 ? "sequence" : "all";
  sequence.value = "";
  frameKeys.value = "";
  timingMode.value = "inherit";
  fps.value = "";
  durations.value = "";
  loop.value = defaultSequenceLoop(next);
  pivotX.value = "";
  pivotY.value = "";
  placement.value = "/";
  Object.assign(metadata, emptySaveAsMetadataForm());
  deliveryId.value = "";
  deliveryItemIndex.value = "";
  result.value = null;
  error.value = null;
}

watch(
  () => props.asset.asset_id,
  () => reset(props.asset),
);

function fillMetadataFromAsset(): void {
  const fields = props.asset.metadata.fields;
  Object.assign(metadata, {
    title: fields.title ?? "",
    summary: fields.summary ?? "",
    description: fields.description ?? "",
    category: fields.category ?? "",
    series: fields.series ?? "",
    applicableScenes: (fields.applicable_scenes ?? []).join("\n"),
    avoidScenes: (fields.avoid_scenes ?? []).join("\n"),
    notes: fields.notes ?? "",
    tags: (fields.tags ?? []).join("\n"),
  });
}

async function submit(): Promise<void> {
  error.value = null;
  result.value = null;
  const built = buildSaveAsParams({
    assetId: assetId.value,
    versionId: versionId.value,
    scope: scope.value,
    sequence: sequence.value,
    frameKeys: frameKeys.value,
    timingMode: timingMode.value as TimingMode,
    fps: fps.value,
    durations: durations.value,
    loop: loop.value,
    pivotX: pivotX.value,
    pivotY: pivotY.value,
    placement: placement.value,
    metadata,
    deliveryId: deliveryId.value,
    deliveryItemIndex: deliveryItemIndex.value,
  });
  if (built.error) {
    error.value = makeError("invalid_request", built.error, { reason: "invalid_value" });
    return;
  }
  if (!built.params) return;
  busy.value = true;
  try {
    const outcome = await api.assetsSaveAs(built.params, newIdempotencyKey("assets.save_as"));
    result.value = outcome;
    notify({ kind: "success", title: `另存任务已排队：${shortId(outcome.job_id)}` });
  } catch (caught) {
    error.value = normalizeError(caught);
    notifyError("提交另存失败", caught);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <details class="rounded border border-base-300 p-2" :open="result !== null || error !== null">
    <summary class="cursor-pointer text-xs font-medium">另存为新资产（assets.save_as）</summary>
    <form class="mt-2 flex flex-col gap-2 text-xs" @submit.prevent="submit">
      <div class="grid gap-2 sm:grid-cols-2">
        <label class="form-control">
          <span class="mb-1 text-base-content/60">来源资产 ID（active 资产）</span>
          <input v-model="assetId" class="input input-xs w-full font-mono" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">版本 version_id（可选；留空绑定当前版本，也可指定历史版本）</span>
          <input v-model="versionId" class="input input-xs w-full font-mono" placeholder="留空 = 当前版本" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">选择范围 selection.scope</span>
          <select v-model="scope" class="select select-xs">
            <option value="sequence">sequence（一个序列 → 单一序列）</option>
            <option value="frames">frames（指定帧键 → default 序列）</option>
            <option value="all">all（全部槽位与序列）</option>
          </select>
        </label>
        <label v-if="scope === 'sequence'" class="form-control">
          <span class="mb-1 text-base-content/60">序列 sequence（留空使用默认序列；继承帧列表/计时/循环/pivot）</span>
          <select v-model="sequence" class="select select-xs">
            <option value="">默认序列</option>
            <option v-for="item in sequences" :key="item.name" :value="item.name">{{ item.name }}（{{ item.frames.length }} 帧）</option>
          </select>
          <span v-if="sequences.length === 0" class="mt-1 text-warning">当前版本没有序列；请改用 all。</span>
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">新资产位置 placement.path（默认 /；非根路径在活跃资产间唯一）</span>
          <input v-model="placement" class="input input-xs w-full font-mono" />
        </label>
      </div>

      <template v-if="scope === 'frames'">
        <label class="form-control">
          <span class="mb-1 text-base-content/60">帧键 frame_keys（逗号或换行分隔，顺序即新序列顺序，最多 1024 个）</span>
          <textarea v-model="frameKeys" rows="2" class="textarea textarea-xs w-full font-mono" placeholder="f00, f01"></textarea>
        </label>
        <div class="grid gap-2 sm:grid-cols-2">
          <label class="form-control">
            <span class="mb-1 text-base-content/60">计时 timing（inherit 仅当默认序列使用 FPS 时继承，否则 Core 返回 timing_required）</span>
            <select v-model="timingMode" class="select select-xs">
              <option value="inherit">inherit（继承默认序列计时）</option>
              <option value="fps">fps（固定帧率）</option>
              <option value="durations">frame_durations_ms（逐帧时长）</option>
            </select>
          </label>
          <label v-if="timingMode === 'fps'" class="form-control">
            <span class="mb-1 text-base-content/60">FPS（有限、&gt;0、≤1000）</span>
            <input v-model="fps" class="input input-xs w-full" inputmode="decimal" placeholder="12" />
          </label>
          <label v-if="timingMode === 'durations'" class="form-control">
            <span class="mb-1 text-base-content/60">逐帧时长 frame_durations_ms（与 frame_keys 等长的正整数毫秒，逗号/空格分隔）</span>
            <input v-model="durations" class="input input-xs w-full font-mono" placeholder="100, 100, 150" />
          </label>
          <div v-if="timingMode !== 'inherit'" class="flex flex-wrap items-center gap-3 sm:col-span-2">
            <label class="flex items-center gap-1">
              <input v-model="loop" type="checkbox" class="checkbox checkbox-xs" />
              loop（循环播放）
            </label>
            <label class="flex items-center gap-1">
              <span>pivot（可选）x</span>
              <input v-model="pivotX" class="input input-xs w-16" inputmode="numeric" />
              <span>y</span>
              <input v-model="pivotY" class="input input-xs w-16" inputmode="numeric" />
            </label>
          </div>
        </div>
      </template>

      <div class="rounded border border-base-300 p-2">
        <div class="mb-1 flex items-center justify-between gap-2">
          <span class="text-sm font-medium">初始元数据 metadata（仅 9 个描述性字段，可选）</span>
          <button type="button" class="btn btn-ghost btn-xs" @click="fillMetadataFromAsset">填入当前元数据</button>
        </div>
        <div class="grid gap-2 sm:grid-cols-2">
          <label class="form-control">
            <span class="mb-1 text-base-content/60">标题 title</span>
            <input v-model="metadata.title" class="input input-xs w-full" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">分类 category</span>
            <input v-model="metadata.category" class="input input-xs w-full" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">摘要 summary</span>
            <input v-model="metadata.summary" class="input input-xs w-full" />
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">系列 series</span>
            <input v-model="metadata.series" class="input input-xs w-full" />
          </label>
          <label class="form-control sm:col-span-2">
            <span class="mb-1 text-base-content/60">描述 description</span>
            <textarea v-model="metadata.description" rows="2" class="textarea textarea-xs w-full"></textarea>
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">适用场景 applicable_scenes（每行一项）</span>
            <textarea v-model="metadata.applicableScenes" rows="2" class="textarea textarea-xs w-full"></textarea>
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">不适用场景 avoid_scenes（每行一项）</span>
            <textarea v-model="metadata.avoidScenes" rows="2" class="textarea textarea-xs w-full"></textarea>
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">备注 notes</span>
            <textarea v-model="metadata.notes" rows="2" class="textarea textarea-xs w-full"></textarea>
          </label>
          <label class="form-control">
            <span class="mb-1 text-base-content/60">标签 tags（逗号或换行分隔）</span>
            <textarea v-model="metadata.tags" rows="2" class="textarea textarea-xs w-full"></textarea>
          </label>
        </div>
      </div>

      <div class="grid gap-2 sm:grid-cols-2">
        <label class="form-control">
          <span class="mb-1 text-base-content/60">来源交付 delivery_id（可选；与下标同时填写，交付必须已交付 delivered）</span>
          <input v-model="deliveryId" class="input input-xs w-full font-mono" placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-base-content/60">交付项下标 delivery_item_index（0 起始）</span>
          <input v-model="deliveryItemIndex" class="input input-xs w-full" inputmode="numeric" placeholder="0" />
        </label>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <button type="submit" class="btn btn-outline btn-sm" :disabled="busy || props.asset.lifecycle.status !== 'active'">
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          另存为新资产
        </button>
        <span v-if="props.asset.lifecycle.status !== 'active'" class="text-warning">资产不在活跃状态，不能另存；请先恢复。</span>
        <span v-else class="text-base-content/60">原资产、版本与元数据保持不变；新资产带 derived_from 关系与来源派生记录。</span>
      </div>
      <ErrorNotice v-if="error" :error="error" title="另存失败" />
    </form>

    <div v-if="result" class="mt-2 flex flex-wrap items-center gap-2 rounded bg-base-200 p-2 text-xs">
      <Badge text="已排队 queued" tone="info" />
      <span>任务 <span class="font-mono">{{ shortId(result.job_id) }}</span></span>
      <button type="button" class="btn btn-primary btn-xs" @click="openJob(result.job_id)">查看任务</button>
      <span class="text-base-content/60">任务成功后可在任务详情中打开新资产。</span>
    </div>
  </details>
</template>
