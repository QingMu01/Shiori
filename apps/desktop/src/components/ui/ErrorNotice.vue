<script setup lang="ts">
import { computed } from "vue";

import { formatTime } from "../../core/format.ts";
import { APPROVAL_ACTION_LABELS, describeError, label } from "../../core/labels.ts";
import { errorReason, isCapabilityMissing } from "../../core/transport.ts";
import type { ApiError } from "../../core/types/index.ts";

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
const approvalInfo = computed(() => {
  const details = props.error.details;
  const parts: string[] = [];
  if (typeof details.approval_action === "string") {
    parts.push(`动作：${label(APPROVAL_ACTION_LABELS, details.approval_action)}`);
  }
  if (typeof details.approval_id === "string") parts.push(`审批 ID：${details.approval_id}`);
  if (typeof details.expires_at === "string") parts.push(`有效期至 ${formatTime(details.expires_at)}`);
  return parts.join(" · ");
});
</script>

<template>
  <!-- A method the running Core does not implement is a neutral state, not a failure. -->
  <div class="alert alert-soft text-sm" :class="missing ? 'alert-info' : 'alert-error'" role="alert">
    <div class="min-w-0">
      <div class="font-medium">
        <span v-if="title">{{ title }}：</span>{{ described.title }}
      </div>
      <div v-if="described.nextStep" class="text-base-content/70">{{ described.nextStep }}</div>
      <div v-if="approvalInfo" class="mt-1 text-xs font-medium">{{ approvalInfo }}</div>
      <div v-if="!compact" class="mt-1 flex flex-wrap items-center gap-1 text-xs opacity-80">
        <span class="badge badge-outline badge-xs font-mono">{{ error.code }}</span>
        <span v-if="errorReason(error)" class="badge badge-outline badge-xs font-mono">{{ errorReason(error) }}</span>
        <span v-if="error.retryable" class="badge badge-outline badge-xs">可重试</span>
      </div>
      <JsonDetails v-if="!compact && hasDetails" :value="error.details" label="错误详情" />
    </div>
  </div>
</template>
