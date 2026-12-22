<script setup lang="ts">
import DeliveriesPanel from "../DeliveriesPanel.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <h2 class="card-title text-base">导出与交付</h2>
        <p class="text-xs text-base-content/70">
          导出由 AI 在调用时直接指定目标目录（不得位于素材库目录或运行时目录内）；
          文件先写入暂存位置，完整成功后才出现在目标目录，并在这里留下交付记录。
        </p>
      </div>
    </section>

    <DeliveriesPanel />
  </div>
</template>
