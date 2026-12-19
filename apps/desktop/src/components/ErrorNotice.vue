<script setup lang="ts">
import { computed } from "vue";

import { describeError } from "../core/labels.ts";
import { errorReason, isCapabilityMissing } from "../core/transport.ts";
import type { ApiError } from "../core/types.ts";

import JsonDetails from "./JsonDetails.vue";

const props = defineProps<{
  error: ApiError;
  title?: string;
  /** Hide the raw message and the details block; the explanation stays. */
  compact?: boolean;
}>();

const missing = computed(() => isCapabilityMissing(props.error));
const described = computed(() => describeError(props.error));
const hasDetails = computed(() => Object.keys(props.error.details).length > 0);
</script>

<template>
  <!-- A method the running Core does not implement is a neutral state, not a failure. -->
  <div class="alert alert-soft text-sm" :class="missing ? 'alert-info' : 'alert-error'" role="alert">
    <div class="min-w-0">
      <div class="font-medium">
        <span v-if="title">{{ title }}：</span>{{ described.title }}
      </div>
      <div v-if="described.nextStep" class="text-base-content/70">{{ described.nextStep }}</div>
      <div v-if="!compact" class="mt-1 flex flex-wrap items-center gap-1 text-xs opacity-80">
        <span class="badge badge-outline badge-xs font-mono">{{ error.code }}</span>
        <span v-if="errorReason(error)" class="badge badge-outline badge-xs font-mono">{{ errorReason(error) }}</span>
        <span v-if="error.retryable" class="badge badge-outline badge-xs">可重试</span>
      </div>
      <JsonDetails v-if="!compact && hasDetails" :value="error.details" label="错误详情" />
    </div>
  </div>
</template>
