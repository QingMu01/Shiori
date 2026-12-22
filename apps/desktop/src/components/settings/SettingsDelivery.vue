<script setup lang="ts">
import DeliveriesPanel from "../DeliveriesPanel.vue";
import SettingsOutputRoots from "./SettingsOutputRoots.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <h2 class="card-title text-base">导出与交付</h2>
        <p class="text-xs text-base-content/70">
          导出只能写入这里登记的导出目录。请先登记目录，再在“智能体”中为对应智能体授权该目录；
          “素材库”里的导出会先写入暂存位置，完整成功后才出现在目标目录，并在这里留下交付记录。
        </p>
      </div>
    </section>

    <SettingsOutputRoots />
    <DeliveriesPanel />
  </div>
</template>
