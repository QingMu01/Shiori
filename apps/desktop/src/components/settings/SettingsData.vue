<script setup lang="ts">
import SettingsBackup from "./SettingsBackup.vue";
import SettingsRetention from "./SettingsRetention.vue";
</script>

<template>
  <div class="flex min-w-0 flex-col gap-4">
    <section class="card bg-base-100 shadow-sm">
      <div class="card-body gap-2 py-3">
        <h2 class="card-title text-base">数据与备份</h2>
        <p class="text-xs text-base-content/70">
          备份是自包含的文件夹，可在需要时校验并恢复到全新的素材库路径。回收站里的素材会在保留期限后自动清理，到期前可在“素材库 > 回收站”恢复。
        </p>
      </div>
    </section>

    <SettingsBackup />
    <SettingsRetention />
  </div>
</template>
