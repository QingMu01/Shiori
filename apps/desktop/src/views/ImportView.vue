<script setup lang="ts">
import { computed, defineAsyncComponent, ref, watch } from "vue";

import StepIndicator from "../components/ui/StepIndicator.vue";
import ChooseFilesStep from "../components/import/ChooseFilesStep.vue";
import DetectPreviewStep from "../components/import/DetectPreviewStep.vue";
import MetadataStep from "../components/import/MetadataStep.vue";
import ResultStep from "../components/import/ResultStep.vue";
import { WIZARD_STEPS } from "../components/import/importWizard.ts";
import { useImportWizard } from "../components/import/useImportWizard.ts";
import { connection, libraryDisplayName } from "../stores/connection.ts";
import { importDrop, takeImportDropPaths } from "../stores/importDrop.ts";
import { navigation } from "../stores/navigation.ts";
import { notify } from "../stores/notice.ts";

const wizard = useImportWizard();
const ImportViewLegacy = defineAsyncComponent(() => import("./ImportViewLegacy.vue"));
const advancedOpen = ref(false);
const currentLibraryLabel = computed(() => {
  const name = connection.activeLibraryName?.trim();
  const alias = connection.activeLibraryAlias?.trim();
  if (name && alias) return `${name}（${alias}）`;
  return name || alias || libraryDisplayName.value;
});
const importTargetLabel = computed(() =>
  wizard.targetLibraryId ? wizard.targetLibraryLabel : currentLibraryLabel.value,
);

watch(
  () => [navigation.active, importDrop.pendingPaths.length] as const,
  ([active, count]) => {
    if (active !== "import" || count === 0) return;
    if (wizard.uploading || wizard.committing) {
      takeImportDropPaths();
      notify({
        kind: "warning",
        title: "当前正在上传或提交导入",
        detail: "请等待当前操作完成后再拖入新文件。",
      });
      return;
    }
    if (wizard.step !== 0) wizard.resetWizard({ cancelUpload: true });
  },
);

function onAdvancedToggle(event: Event): void {
  const target = event.currentTarget as HTMLDetailsElement | null;
  advancedOpen.value = target?.open === true;
}

function resetImport(): void {
  wizard.resetWizard();
}
</script>

<template>
  <div
    class="mx-auto flex min-w-0 max-w-6xl flex-col gap-4"
    :class="wizard.step === 1 ? 'h-full min-h-0' : ''"
  >
    <div class="flex flex-wrap items-start justify-between gap-3">
      <div>
        <h2 class="text-lg font-semibold">导入素材</h2>
        <p class="text-sm text-base-content/60">
          选择 PNG 文件或文件夹，确认帧结构与预览，补充可选信息后导入素材库。
        </p>
        <p class="mt-0.5 text-xs text-base-content/60">
          目标素材库：<span class="font-medium text-base-content">{{ importTargetLabel }}</span>
          <span v-if="wizard.targetLibraryId" class="ml-1">（本次导入已固定目标库；上传/提交期间禁止切换素材库）</span>
        </p>
      </div>
      <button
        v-if="wizard.step === 1 || wizard.step === 2"
        type="button"
        class="btn btn-ghost btn-sm"
        :disabled="wizard.committing"
        @click="resetImport"
      >
        重新上传 / 取消
      </button>
    </div>

    <div class="card shrink-0 bg-base-100 shadow-sm">
      <div class="card-body py-2">
        <StepIndicator :steps="WIZARD_STEPS" :current="wizard.step" />
      </div>
    </div>

    <ChooseFilesStep v-if="wizard.step === 0" :wizard="wizard" />
    <DetectPreviewStep v-else-if="wizard.step === 1" :wizard="wizard" />
    <MetadataStep v-else-if="wizard.step === 2" :wizard="wizard" />
    <ResultStep v-else :wizard="wizard" />

    <details
      v-if="wizard.step === 0"
      class="rounded-box border border-base-300 bg-base-100 shadow-sm"
      @toggle="onAdvancedToggle"
    >
      <summary class="cursor-pointer px-4 py-3 text-sm font-medium">
        高级：从已登记的导入目录导入
      </summary>
      <div v-if="advancedOpen" class="border-t border-base-300 p-4">
        <ImportViewLegacy />
      </div>
    </details>
  </div>
</template>
