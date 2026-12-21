<script setup lang="ts">
import { computed, ref } from "vue";

import SettingsAnalysis from "../components/settings/SettingsAnalysis.vue";
import SettingsApprovalPolicy from "../components/settings/SettingsApprovalPolicy.vue";
import SettingsBackup from "../components/settings/SettingsBackup.vue";
import SettingsControlledTerms from "../components/settings/SettingsControlledTerms.vue";
import SettingsFieldPolicies from "../components/settings/SettingsFieldPolicies.vue";
import SettingsImportRoots from "../components/settings/SettingsImportRoots.vue";
import SettingsOutputRoots from "../components/settings/SettingsOutputRoots.vue";
import SettingsProviders from "../components/settings/SettingsProviders.vue";
import SettingsRetention from "../components/settings/SettingsRetention.vue";
import SettingsTagPromotion from "../components/settings/SettingsTagPromotion.vue";

type Section =
  | "analysis"
  | "providers"
  | "field_policy"
  | "tag_promotion"
  | "terms"
  | "roots"
  | "output_roots"
  | "approval"
  | "backup"
  | "retention";

const SECTIONS: readonly { id: Section; label: string; hint: string }[] = [
  { id: "analysis", label: "分析与任务策略", hint: "时区、日预算、并发上限与四类任务的触发方式、时间窗、提供方和外发授权" },
  { id: "providers", label: "提供方", hint: "模型提供方的端点、模型、能力与费用；只涉及密钥环境变量名" },
  { id: "field_policy", label: "字段策略", hint: "描述性字段开放或受限，以及允许写入的主体类型" },
  { id: "tag_promotion", label: "标签晋升", hint: "自动晋升策略、晋升记录与按批次回滚" },
  { id: "terms", label: "受控词表", hint: "规范名与别名的归一化映射" },
  { id: "roots", label: "导入根", hint: "允许导入引用的白名单目录" },
  { id: "output_roots", label: "输出根", hint: "受控导出的库外受管目录与登记/移除" },
  { id: "approval", label: "审批策略", hint: "批量删除阈值、审批有效期、受限字段审批与待审上限" },
  { id: "backup", label: "备份与恢复", hint: "创建自包含备份、只读校验与恢复到全新库路径" },
  { id: "retention", label: "保留策略", hint: "回收站保留期限、到期重算与按 ID 提前物理清除" },
];

const active = ref<Section>("analysis");
const current = computed(() => SECTIONS.find((section) => section.id === active.value));
</script>

<template>
  <div class="mx-auto flex max-w-6xl flex-col gap-4">
    <div class="alert alert-warning alert-soft text-sm">
      <div>
        <div class="font-medium">受保护的管理入口</div>
        桌面窗口通过管理员通道调用 <code class="rounded bg-base-200 px-1">admin.*</code> 方法：这里的每项修改都会写入审计，并对所有 AI 会话立即生效。
      </div>
    </div>

    <div
      role="tablist"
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
        @click="active = section.id"
      >
        {{ section.label }}
      </button>
    </div>
    <div class="text-xs text-base-content/60">{{ current?.hint }}</div>

    <SettingsAnalysis v-if="active === 'analysis'" />
    <SettingsProviders v-else-if="active === 'providers'" />
    <SettingsFieldPolicies v-else-if="active === 'field_policy'" />
    <SettingsTagPromotion v-else-if="active === 'tag_promotion'" />
    <SettingsControlledTerms v-else-if="active === 'terms'" />
    <SettingsImportRoots v-else-if="active === 'roots'" />
    <SettingsOutputRoots v-else-if="active === 'output_roots'" />
    <SettingsApprovalPolicy v-else-if="active === 'approval'" />
    <SettingsBackup v-else-if="active === 'backup'" />
    <SettingsRetention v-else />
  </div>
</template>
