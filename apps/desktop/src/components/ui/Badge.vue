<script setup lang="ts">
defineProps<{
  text: string;
  tone?: "neutral" | "info" | "success" | "warning" | "error" | "primary" | "ghost";
}>();

// Full class names are listed so Tailwind's scanner can see them.
const TONES = {
  neutral: "badge-neutral",
  info: "badge-info",
  success: "badge-success",
  warning: "badge-warning",
  error: "badge-error",
  primary: "badge-primary",
  ghost: "badge-ghost",
} as const;
</script>

<template>
  <span class="badge badge-sm whitespace-nowrap" :class="TONES[tone ?? 'neutral']">{{ text }}</span>
</template>
