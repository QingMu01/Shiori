<script setup lang="ts">
import JsonDetails from "./JsonDetails.vue";
import { dismissNotice, notices } from "../../stores/notice.ts";

const ALERT = {
  info: "alert-info",
  success: "alert-success",
  warning: "alert-warning",
  error: "alert-error",
} as const;
</script>

<template>
  <div class="pointer-events-none fixed right-4 bottom-4 z-50 flex w-[min(24rem,calc(100vw-2rem))] flex-col gap-2">
    <div
      v-for="item in notices.items"
      :key="item.id"
      class="alert alert-soft pointer-events-auto text-sm shadow-lg"
      :class="ALERT[item.kind]"
    >
      <div class="min-w-0 flex-1">
        <div class="break-words font-medium">{{ item.title }}</div>
        <div v-if="item.detail" class="text-base-content/70">{{ item.detail }}</div>
        <div v-if="item.nextStep" class="text-base-content/70">{{ item.nextStep }}</div>
        <JsonDetails v-if="item.error" :value="item.error" label="错误详情" />
      </div>
      <button type="button" class="btn btn-ghost btn-xs" aria-label="关闭" @click="dismissNotice(item.id)">✕</button>
    </div>
  </div>
</template>
