<script setup lang="ts">
import StatusView from "../../views/StatusView.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <div class="rounded-box border border-base-300 bg-base-100 px-3 py-2.5 text-xs text-base-content/70">
      <span class="font-medium text-base-content">Core 是独立进程：</span>
      关闭桌面窗口后，Core 会继续在后台运行，AI 会话和任务不受影响。停止或重启 Core 会中断正在进行的 AI 会话与任务；维护操作会写入审计。
    </div>
    <StatusView />
  </div>
</template>
