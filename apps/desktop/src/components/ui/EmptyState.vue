<script setup lang="ts">
defineProps<{
  title: string;
  description?: string;
  actionLabel?: string;
  compact?: boolean;
}>();

const emit = defineEmits<{ action: [] }>();
</script>

<template>
  <div
    class="flex flex-col items-center justify-center gap-2 rounded-box border border-dashed border-base-300 bg-base-100/60 px-6 text-center"
    :class="compact ? 'py-6' : 'py-12'"
  >
    <div v-if="$slots.default" class="min-w-0 max-w-full text-sm text-base-content/70">
      <slot />
    </div>
    <h2 class="text-base font-semibold">{{ title }}</h2>
    <p v-if="description" class="max-w-md whitespace-pre-wrap text-sm text-base-content/70">{{ description }}</p>
    <button v-if="actionLabel" type="button" class="btn btn-primary btn-sm mt-2" @click="emit('action')">
      {{ actionLabel }}
    </button>
  </div>
</template>
