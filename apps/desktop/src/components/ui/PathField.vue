<script setup lang="ts">
import { computed, ref } from "vue";

import { isDesktopAvailable, pickDirectory, pickFile } from "../../core/shell/desktop.ts";
import { normalizeError } from "../../core/transport.ts";

const props = withDefaults(
  defineProps<{
    modelValue: string;
    placeholder?: string;
    title?: string;
    extensions?: string[];
    picker?: "directory" | "file" | "save";
    disabled?: boolean;
  }>(),
  {
    placeholder: "",
    picker: "file",
    disabled: false,
  },
);

const emit = defineEmits<{ "update:modelValue": [value: string] }>();

const canBrowse = isDesktopAvailable();
const picking = ref(false);
const error = ref<string | null>(null);

const value = computed({
  get: () => props.modelValue,
  set: (next: string) => emit("update:modelValue", next),
});

async function browse(): Promise<void> {
  if (!canBrowse || picking.value || props.disabled) return;
  picking.value = true;
  error.value = null;
  try {
    let picked: string | null;
    if (props.picker === "directory") {
      picked = await pickDirectory({ title: props.title, startDir: props.modelValue.trim() || undefined });
    } else {
      // The shell currently exposes one file picker; "save" paths are typed or chosen with it.
      picked = await pickFile({
        title: props.title,
        extensions: props.extensions?.length ? props.extensions : undefined,
      });
    }
    if (picked) value.value = picked;
  } catch (caught) {
    error.value = normalizeError(caught).message;
  } finally {
    picking.value = false;
  }
}
</script>

<template>
  <div class="flex min-w-0 flex-col gap-1">
    <div class="flex min-w-0 items-center gap-2">
      <input
        v-model="value"
        class="input input-sm min-w-0 flex-1 font-mono"
        :placeholder="placeholder"
        :disabled="disabled"
        :aria-label="title ?? placeholder ?? '路径'"
      />
      <button
        v-if="canBrowse"
        type="button"
        class="btn btn-ghost btn-sm shrink-0"
        :disabled="disabled || picking"
        @click="browse"
      >
        <span v-if="picking" class="loading loading-spinner loading-xs"></span>
        {{ picking ? "选择中…" : "选择…" }}
      </button>
    </div>
    <p v-if="error" class="text-xs text-error">{{ error }}</p>
  </div>
</template>
