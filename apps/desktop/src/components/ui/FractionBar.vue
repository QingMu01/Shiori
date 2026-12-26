<script setup lang="ts">
import { computed } from "vue";

import { formatNumber, formatPercent } from "../../core/format.ts";

const props = defineProps<{
  numerator: number;
  denominator: number;
  label?: string;
}>();

const ratio = computed(() => (props.denominator > 0 ? Math.max(0, Math.min(1, props.numerator / props.denominator)) : 0));
</script>

<template>
  <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs sm:flex-nowrap">
    <span class="max-w-full shrink-0 truncate" :title="label">{{ label }}</span>
    <div class="order-last w-full min-w-0 sm:order-none sm:w-auto sm:flex-1">
      <progress class="progress progress-primary h-2 w-full" :value="Math.round(ratio * 100)" max="100"></progress>
    </div>
    <span class="ml-auto shrink-0 whitespace-nowrap text-right tabular-nums">
      {{ formatNumber(numerator) }} / {{ formatNumber(denominator) }}（{{ formatPercent(numerator, denominator) }}）
    </span>
  </div>
</template>
