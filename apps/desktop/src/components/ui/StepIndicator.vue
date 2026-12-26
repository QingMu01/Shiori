<script setup lang="ts">
type StepItem = string | { label: string; hint?: string };

const props = defineProps<{
  steps: readonly StepItem[];
  /** Zero-based index of the current step. */
  current: number;
}>();

function stepLabel(step: StepItem): string {
  return typeof step === "string" ? step : step.label;
}

function stepHint(step: StepItem): string | undefined {
  return typeof step === "string" ? undefined : step.hint;
}

function stepClass(index: number): string {
  if (index < props.current) return "border-primary bg-primary text-primary-content";
  if (index === props.current) return "border-primary font-semibold text-primary";
  return "border-base-300 text-base-content/50";
}
</script>

<template>
  <ol class="flex w-full flex-wrap items-center gap-x-3 gap-y-2 text-xs" aria-label="步骤">
    <li v-for="(step, index) in steps" :key="index" class="flex min-w-0 items-center gap-2">
      <span
        class="grid h-6 w-6 shrink-0 place-items-center rounded-full border bg-base-100 tabular-nums"
        :class="stepClass(index)"
        :aria-current="index === current ? 'step' : undefined"
      >
        {{ index + 1 }}
      </span>
      <span class="min-w-0">
        <span class="block" :class="index === current ? 'text-base-content' : 'text-base-content/70'">
          {{ stepLabel(step) }}
        </span>
        <span v-if="stepHint(step)" class="block text-[11px] text-base-content/50">{{ stepHint(step) }}</span>
      </span>
      <span v-if="index < steps.length - 1" class="hidden h-px w-4 shrink-0 bg-base-300 sm:block" aria-hidden="true"></span>
    </li>
  </ol>
</template>
