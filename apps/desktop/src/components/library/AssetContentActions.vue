<script setup lang="ts">
import { ref, watch } from "vue";

import AssetExportPanel from "./AssetExportPanel.vue";
import AssetSaveAsPanel from "./AssetSaveAsPanel.vue";
import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatTime, shortId } from "../../core/format.ts";
import { LIFECYCLE_LABELS, UPDATE_STATUS_LABELS, label, warningLabel } from "../../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, AssetView, CoreWarning, MoveAssetItem } from "../../core/types/index.ts";
import { notify, notifyError } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView }>();
const emit = defineEmits<{ changed: [] }>();

type Action = "move" | "trash" | "restore_version" | null;

const busy = ref<Action>(null);
const moveInput = ref(props.asset.placement.path);
const expectedBase = ref(props.asset.placement.path);
const useExpectedPlacement = ref(true);
const moveError = ref<ApiError | null>(null);
const moveNotice = ref("");
const trashError = ref<ApiError | null>(null);
const trashNotice = ref("");
const confirmTrashOpen = ref(false);
const restoreVersionInput = ref("");
const restoreVersionError = ref<ApiError | null>(null);
const restoreVersionNotice = ref("");
const restoreVersionWarnings = ref<CoreWarning[]>([]);

watch(
  () => props.asset.asset_id,
  () => {
    moveInput.value = props.asset.placement.path;
    expectedBase.value = props.asset.placement.path;
    moveError.value = null;
    moveNotice.value = "";
    trashError.value = null;
    trashNotice.value = "";
    restoreVersionInput.value = "";
    restoreVersionError.value = null;
    restoreVersionNotice.value = "";
    restoreVersionWarnings.value = [];
  },
);

// Follow external placement changes unless the human has an unsaved edit.
watch(
  () => props.asset.placement.path,
  (path, oldPath) => {
    if (moveInput.value === oldPath || moveInput.value === "") {
      moveInput.value = path;
      expectedBase.value = path;
    }
  },
);

async function moveAsset(): Promise<void> {
  moveError.value = null;
  moveNotice.value = "";
  busy.value = "move";
  const item: MoveAssetItem = {
    asset_id: props.asset.asset_id,
    placement: { path: moveInput.value.trim() },
  };
  if (useExpectedPlacement.value) item.expected_placement = { path: expectedBase.value };
  try {
    const result = await api.assetsMove(
      { items: [item] },
      newIdempotencyKey("assets.move"),
    );
    const first = result.items[0];
    if (!first) {
      moveError.value = makeError("internal", "Core 没有返回移动结果。");
      return;
    }
    if (first.ok) {
      const placement = first.placement?.path ?? item.placement.path;
      moveInput.value = placement;
      expectedBase.value = placement;
      const statusText = label(UPDATE_STATUS_LABELS, first.status) || first.status;
      moveNotice.value = `位置：${placement}（${statusText}）`;
      notify({ kind: "success", title: `位置已更新为 ${placement}` });
      emit("changed");
      return;
    }
    if (first.error) {
      moveError.value = first.error;
      notifyError("移动失败", first.error);
    } else {
      moveError.value = makeError("internal", "移动失败，Core 未返回错误详情。");
    }
  } catch (caught) {
    moveError.value = normalizeError(caught);
    notifyError("移动失败", caught);
  } finally {
    busy.value = null;
  }
}

async function trashAsset(): Promise<void> {
  confirmTrashOpen.value = false;
  trashError.value = null;
  trashNotice.value = "";
  busy.value = "trash";
  try {
    const result = await api.assetsTrash(
      { items: [{ asset_id: props.asset.asset_id, expected_version: props.asset.current_version_id }] },
      newIdempotencyKey("assets.trash"),
    );
    const first = result.items[0];
    if (!first) {
      trashError.value = makeError("internal", "Core 没有返回移入回收站的结果。");
      return;
    }
    if (first.ok) {
      const statusText = label(UPDATE_STATUS_LABELS, first.status) || first.status;
      const purgeText = first.purge_after ? `，预计 ${formatTime(first.purge_after)} 清除` : "";
      trashNotice.value = `已移入回收站${purgeText}（${statusText}）`;
      notify({
        kind: "success",
        title: "已移入回收站",
        detail: first.purge_after ? `到期物理清除时间：${formatTime(first.purge_after)}` : undefined,
      });
      emit("changed");
      return;
    }
    if (first.error) {
      trashError.value = first.error;
      notifyError("移入回收站失败", first.error);
    } else {
      trashError.value = makeError("internal", "移入回收站失败，Core 未返回错误详情。");
    }
  } catch (caught) {
    trashError.value = normalizeError(caught);
    notifyError("移入回收站失败", caught);
  } finally {
    busy.value = null;
  }
}

async function restoreVersion(): Promise<void> {
  restoreVersionError.value = null;
  restoreVersionNotice.value = "";
  restoreVersionWarnings.value = [];
  busy.value = "restore_version";
  try {
    const result = await api.restoreVersion(
      {
        asset_id: props.asset.asset_id,
        expected_version: props.asset.current_version_id,
        version_id: restoreVersionInput.value.trim(),
      },
      newIdempotencyKey("assets.restore_version"),
    );
    restoreVersionWarnings.value = result.warnings ?? [];
    const statusText = label(UPDATE_STATUS_LABELS, result.status) || result.status;
    restoreVersionNotice.value = `${statusText} · 当前版本 ${shortId(result.current_version_id)}（恢复自 ${shortId(result.restored_from_version_id)}）`;
    notify({
      kind: result.changed ? "success" : "info",
      title: result.changed ? "已恢复历史版本" : "当前已是该版本",
    });
    if (result.changed) {
      restoreVersionInput.value = "";
      emit("changed");
    }
  } catch (caught) {
    restoreVersionError.value = normalizeError(caught);
    notifyError("恢复历史版本失败", caught);
  } finally {
    busy.value = null;
  }
}
</script>

<template>
  <div class="flex flex-col gap-3 rounded border border-base-300 p-3">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <h3 class="text-sm font-medium">内容与生命周期</h3>
      <div class="flex flex-wrap items-center gap-2 text-xs">
        <span class="text-base-content/60">当前位置</span>
        <span class="font-mono">{{ asset.placement.path }}</span>
        <Badge :text="label(LIFECYCLE_LABELS, asset.lifecycle.status)" tone="ghost" />
      </div>
    </div>
    <div v-if="asset.lifecycle.status === 'trashed'" class="text-xs text-warning">
      资产在回收站中<template v-if="asset.lifecycle.purge_after">，预计 {{ formatTime(asset.lifecycle.purge_after) }} 清除</template>；恢复前不能修改位置或内容。
    </div>

    <form class="flex flex-wrap items-end gap-2 text-xs" @submit.prevent="moveAsset">
      <label class="form-control min-w-0 flex-1 sm:min-w-52">
        <span class="mb-1 text-base-content/60">新位置 placement.path</span>
        <input
          v-model="moveInput"
          class="input input-xs w-full font-mono"
          placeholder="/effects/burst"
          :disabled="busy !== null || asset.lifecycle.status !== 'active'"
        />
      </label>
      <label class="flex items-center gap-1 pb-1">
        <input
          v-model="useExpectedPlacement"
          type="checkbox"
          class="checkbox checkbox-xs"
          :disabled="busy !== null || asset.lifecycle.status !== 'active'"
        />
        并发前检 expected_placement（{{ expectedBase }}）
      </label>
      <button
        type="submit"
        class="btn btn-outline btn-sm"
        :disabled="busy !== null || asset.lifecycle.status !== 'active'"
      >
        {{ busy === "move" ? "移动中…" : "移动" }}
      </button>
      <button
        type="button"
        class="btn btn-outline btn-error btn-sm"
        :disabled="busy !== null || asset.lifecycle.status !== 'active'"
        @click="confirmTrashOpen = true"
      >
        {{ busy === "trash" ? "处理中…" : "移入回收站" }}
      </button>
    </form>
    <div v-if="moveNotice" class="text-xs text-success">{{ moveNotice }}</div>
    <ErrorNotice v-if="moveError" :error="moveError" title="移动失败" />
    <div v-if="trashNotice" class="text-xs text-success">{{ trashNotice }}</div>
    <ErrorNotice v-if="trashError" :error="trashError" title="移入回收站失败" />

    <details class="rounded border border-base-300 p-2">
      <summary class="cursor-pointer text-xs text-base-content/70">恢复历史版本</summary>
      <form class="mt-2 flex flex-wrap items-end gap-2 text-xs" @submit.prevent="restoreVersion">
        <label class="form-control min-w-0 flex-1 sm:min-w-64">
          <span class="mb-1 text-base-content/60">历史 version_id（将以新版本 origin=restore 恢复）</span>
          <input
            v-model="restoreVersionInput"
            class="input input-xs w-full font-mono"
            placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
            :disabled="busy !== null || asset.lifecycle.status !== 'active'"
          />
        </label>
        <button
          type="submit"
          class="btn btn-outline btn-sm"
          :disabled="busy !== null || !restoreVersionInput.trim() || asset.lifecycle.status !== 'active'"
        >
          {{ busy === "restore_version" ? "恢复中…" : "恢复版本" }}
        </button>
      </form>
      <div v-if="restoreVersionNotice" class="mt-1 text-xs text-success">{{ restoreVersionNotice }}</div>
      <div v-for="(warning, index) in restoreVersionWarnings" :key="index" class="mt-1 text-xs text-warning">
        {{ warningLabel(warning.code) }}：{{ warning.message }}
      </div>
      <ErrorNotice v-if="restoreVersionError" class="mt-2" :error="restoreVersionError" title="恢复历史版本失败" />
    </details>

    <AssetExportPanel :asset="asset" />
    <AssetSaveAsPanel :asset="asset" />

    <ConfirmDialog
      :open="confirmTrashOpen"
      title="移入回收站"
      :message="`将资产 ${asset.metadata.fields.title || shortId(asset.asset_id)} 移入回收站？回收站保留期到期后会被物理清除；期间可按资产 ID 恢复。`"
      confirm-label="移入回收站"
      danger
      :busy="busy === 'trash'"
      @confirm="trashAsset"
      @cancel="confirmTrashOpen = false"
    />
  </div>
</template>
