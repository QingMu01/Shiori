<script setup lang="ts">
defineProps<{
  open: boolean;
  title: string;
  message?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  /** Irreversible actions get the destructive style. */
  danger?: boolean;
  busy?: boolean;
}>();

const emit = defineEmits<{ confirm: []; cancel: [] }>();
</script>

<template>
  <dialog class="modal" :class="{ 'modal-open': open }">
    <div class="modal-box max-w-lg">
      <h3 class="text-lg font-semibold">{{ title }}</h3>
      <p class="py-4 text-sm whitespace-pre-wrap">{{ message }}</p>
      <div class="modal-action">
        <button type="button" class="btn btn-ghost btn-sm" :disabled="busy" @click="emit('cancel')">
          {{ cancelLabel ?? "取消" }}
        </button>
        <button
          type="button"
          class="btn btn-sm"
          :class="danger ? 'btn-error' : 'btn-primary'"
          :disabled="busy"
          @click="emit('confirm')"
        >
          <span v-if="busy" class="loading loading-spinner loading-xs"></span>
          {{ confirmLabel ?? "确认" }}
        </button>
      </div>
    </div>
    <div class="modal-backdrop" @click="!busy && emit('cancel')"></div>
  </dialog>
</template>
