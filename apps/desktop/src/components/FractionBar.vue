<script setup lang="ts">
import { computed } from "vue";

import { formatNumber, formatPercent } from "../core/format.ts";

const props = defineProps<{
  numerator: number;
  denominator: number;
  label?: string;
}>();

const ratio = computed(() => (props.denominator > 0 ? Math.max(0, Math.min(1, props.numerator / props.denominator)) : 0));
</script>

<template>
  <div class="flex items-center gap-2 text-xs">
    <span class="w-20 shrink-0 truncate sm:w-24 lg:w-32" :title="label">{{ label }}</span>
    <progress class="progress progress-primary h-2 min-w-0 flex-1" :value="Math.round(ratio * 100)" max="100"></progress>
    <span class="w-28 shrink-0 text-right tabular-nums sm:w-32 lg:w-44">
      {{ formatNumber(numerator) }} / {{ formatNumber(denominator) }}（{{ formatPercent(numerator, denominator) }}）
    </span>
  </div>
</template>
