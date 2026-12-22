<script setup lang="ts">
import { ref, watch } from "vue";

import AnalysisView from "../../views/AnalysisView.vue";
import { navigation } from "../../stores/navigation.ts";
import SettingsAnalysis from "./SettingsAnalysis.vue";
import SettingsProviders from "./SettingsProviders.vue";

type SubTab = "providers" | "analysis";

const subTab = ref<SubTab>("providers");

// Retrying failed units from other views hands over a batch preset; show the
// analysis progress tab so AnalysisView is mounted and consumes it.
watch(
  () => navigation.batchPreset,
  (params) => {
    if (params) subTab.value = "analysis";
  },
  { immediate: true },
);
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <div class="rounded-box border border-info/30 bg-info/5 px-3 py-2.5 text-sm">
      <span class="font-medium">模型分析（可选）：</span>
      <span class="text-xs text-base-content/70">
        未配置提供方或未允许外发时，搜索仍可使用词法与已有索引，不会自动把素材发送给外部模型。
      </span>
      <ol class="mt-2 flex flex-col gap-1 text-xs text-base-content/70 sm:flex-row sm:flex-wrap sm:gap-3">
        <li>1. 在“模型提供方”登记本机或内网模型服务</li>
        <li>2. 在“高级：任务触发、外发授权与预算”中启用任务并明确允许外发</li>
        <li>3. 在“分析进度与用量”查看覆盖率、预演批次并提交</li>
      </ol>
    </div>

    <div
      role="tablist"
      aria-label="AI 与分析子分区"
      class="flex flex-wrap items-center gap-1.5 rounded-box border border-base-300 bg-base-200 p-1.5"
    >
      <button
        type="button"
        role="tab"
        class="btn btn-sm h-auto min-h-0 border"
        :class="subTab === 'providers' ? 'btn-primary shadow-sm' : 'btn-ghost border-transparent'"
        :aria-selected="subTab === 'providers'"
        @click="subTab = 'providers'"
      >
        模型提供方
      </button>
      <button
        type="button"
        role="tab"
        class="btn btn-sm h-auto min-h-0 border"
        :class="subTab === 'analysis' ? 'btn-primary shadow-sm' : 'btn-ghost border-transparent'"
        :aria-selected="subTab === 'analysis'"
        @click="subTab = 'analysis'"
      >
        分析进度与用量
      </button>
    </div>

    <template v-if="subTab === 'providers'">
      <SettingsProviders />
      <details class="rounded-box border border-base-300 bg-base-100">
        <summary class="cursor-pointer select-none px-4 py-3 text-sm font-medium">
          高级：任务触发、外发授权与预算
          <span class="ml-2 text-xs font-normal text-base-content/60">默认不发起任何外部模型调用</span>
        </summary>
        <div class="flex flex-col gap-3 border-t border-base-300 p-3">
          <p class="text-xs text-base-content/60">
            这里设置库级时区、日预算、并发上限，以及四类任务的启用、触发方式、提供方、时间窗和外发授权。只有任务已启用、提供方具备能力且已启用、预算/并发/时间窗满足并明确允许外发时，才会发起模型调用。
          </p>
          <SettingsAnalysis />
        </div>
      </details>
    </template>
    <AnalysisView v-else />
  </div>
</template>
