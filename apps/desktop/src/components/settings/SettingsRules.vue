<script setup lang="ts">
import SettingsApprovalPolicy from "./SettingsApprovalPolicy.vue";
import SettingsControlledTerms from "./SettingsControlledTerms.vue";
import SettingsFieldPolicies from "./SettingsFieldPolicies.vue";
import SettingsImportRoots from "./SettingsImportRoots.vue";
import SettingsTagPromotion from "./SettingsTagPromotion.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-5">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <h2 class="card-title text-base">高级规则与权限</h2>
        <p class="text-xs text-base-content/70">
          这些规则决定 AI 能写哪些描述字段、标签是否自动晋升、哪些操作需要人工审批，以及脚本或 AI 可以直接引用哪些本机目录。
          修改会立即对所有智能体生效并写入审计，请确认影响后再保存。
        </p>
      </div>
    </section>

    <section class="flex min-w-0 flex-col gap-3">
      <div>
        <h3 class="text-sm font-semibold">字段与标签</h3>
        <p class="text-xs text-base-content/60">控制描述字段的写入范围，以及标签的自动晋升和别名归一化。</p>
      </div>
      <SettingsFieldPolicies />
      <SettingsTagPromotion />
      <details class="rounded-box border border-base-300 bg-base-100">
        <summary class="cursor-pointer select-none px-4 py-3 text-sm font-medium">
          受控词表
          <span class="ml-2 text-xs font-normal text-base-content/60">规范名称与别名归一化</span>
        </summary>
        <div class="border-t border-base-300 p-3">
          <SettingsControlledTerms />
        </div>
      </details>
    </section>

    <section class="flex min-w-0 flex-col gap-3">
      <div>
        <h3 class="text-sm font-semibold">审批策略</h3>
        <p class="text-xs text-base-content/60">设置批量删除、受限字段写入等操作的人工审批阈值与有效期。</p>
      </div>
      <SettingsApprovalPolicy />
    </section>

    <section class="flex min-w-0 flex-col gap-3">
      <div>
        <h3 class="text-sm font-semibold">导入目录</h3>
        <p class="text-xs text-base-content/60">
          桌面导入向导通常通过受控上传选择文件，不需要配置导入根；只有脚本或 AI 直接按路径引用本机文件时才需要。修改会立即生效并写入审计。
        </p>
      </div>
      <details class="rounded-box border border-base-300 bg-base-100">
        <summary class="cursor-pointer select-none px-4 py-3 text-sm font-medium">
          导入根目录（高级）
          <span class="ml-2 text-xs font-normal text-base-content/60">允许按路径引用的白名单目录</span>
        </summary>
        <div class="border-t border-base-300 p-3">
          <SettingsImportRoots />
        </div>
      </details>
    </section>
  </div>
</template>
