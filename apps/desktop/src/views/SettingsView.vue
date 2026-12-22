<script setup lang="ts">
import { computed } from "vue";

import { SETTINGS_SECTION_LABELS, label } from "../core/labels.ts";
import { navigation, type SettingsSection } from "../stores/navigation.ts";
import SettingsAi from "../components/settings/SettingsAi.vue";
import SettingsData from "../components/settings/SettingsData.vue";
import SettingsDelivery from "../components/settings/SettingsDelivery.vue";
import SettingsDiagnostics from "../components/settings/SettingsDiagnostics.vue";
import SettingsRules from "../components/settings/SettingsRules.vue";

const SECTIONS: readonly { id: SettingsSection; hint: string }[] = [
  { id: "ai", hint: "模型提供方、任务策略，以及分析覆盖率与用量；模型分析为可选功能。" },
  { id: "delivery", hint: "登记导出目录并查看导出交付记录。" },
  { id: "backup", hint: "备份与恢复素材库，调整回收站保留期限。" },
  { id: "rules", hint: "字段策略、标签晋升、受控词表、审批策略与导入目录。" },
  { id: "diagnostics", hint: "Core 进程、维护开关、索引重建与任务诊断。" },
];

const active = computed(() => navigation.settingsSection);
const currentHint = computed(() => SECTIONS.find((section) => section.id === active.value)?.hint ?? "");
const showAdvancedBanner = computed(() => active.value === "rules" || active.value === "diagnostics");

function select(section: SettingsSection): void {
  navigation.settingsSection = section;
}
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <div class="flex min-w-0 flex-col gap-1">
      <h2 class="text-lg font-semibold">设置</h2>
      <p class="text-sm text-base-content/60">AI 与分析、导出与交付、数据与备份、高级规则与权限、系统与诊断。</p>
    </div>

    <div
      role="tablist"
      aria-label="设置分区"
      class="flex flex-wrap items-center gap-1.5 rounded-box border border-base-300 bg-base-200 p-1.5"
    >
      <button
        v-for="section in SECTIONS"
        :key="section.id"
        type="button"
        role="tab"
        class="btn btn-sm h-auto min-h-0 border"
        :class="active === section.id ? 'btn-primary shadow-sm' : 'btn-ghost border-transparent'"
        :aria-selected="active === section.id"
        @click="select(section.id)"
      >
        {{ label(SETTINGS_SECTION_LABELS, section.id) }}
      </button>
    </div>
    <div class="text-xs text-base-content/60">{{ currentHint }}</div>

    <div
      v-if="showAdvancedBanner"
      class="rounded-box border border-warning/40 bg-warning/5 px-3 py-2 text-xs text-base-content/80"
    >
      高级设置：修改会影响 AI 写入权限、后台任务或 Core 进程；操作会写入审计。
    </div>

    <SettingsAi v-if="active === 'ai'" />
    <SettingsDelivery v-else-if="active === 'delivery'" />
    <SettingsData v-else-if="active === 'backup'" />
    <SettingsRules v-else-if="active === 'rules'" />
    <SettingsDiagnostics v-else />
  </div>
</template>
