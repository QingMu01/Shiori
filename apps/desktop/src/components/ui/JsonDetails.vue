<script setup lang="ts">
import { computed } from "vue";

import { jsonText } from "../../core/format.ts";

const props = defineProps<{ value: unknown; label?: string }>();
const text = computed(() => jsonText(props.value));
</script>

<template>
  <details class="group">
    <summary class="cursor-pointer select-none text-xs opacity-70 hover:opacity-100">
      {{ label ?? "查看 JSON" }}
    </summary>
    <pre class="mt-1 max-h-80 overflow-auto whitespace-pre-wrap break-all rounded bg-base-200 p-2 font-mono text-xs">{{ text }}</pre>
  </details>
</template>
