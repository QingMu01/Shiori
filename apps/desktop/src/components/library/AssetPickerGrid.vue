<script setup lang="ts">
import { computed } from "vue";

import Badge from "../ui/Badge.vue";
import Thumbnail from "../ui/Thumbnail.vue";
import { ASSET_CLASS_LABELS, FRAME_MODE_LABELS, label } from "../../core/labels.ts";
import type { SearchCard } from "../../core/types/index.ts";

const props = defineProps<{
  cards: SearchCard[];
  /** Asset IDs currently ticked. */
  modelValue: string[];
  loading?: boolean;
  emptyText?: string;
}>();

const emit = defineEmits<{ "update:modelValue": [value: string[]]; open: [assetId: string] }>();

const checked = computed(() => new Set(props.modelValue));

function toggle(assetId: string): void {
  const next = new Set(props.modelValue);
  if (next.has(assetId)) next.delete(assetId);
  else next.add(assetId);
  emit("update:modelValue", [...next]);
}

function factsText(card: SearchCard): string {
  const facts = card.facts;
  const parts = [`${facts.source_width}×${facts.source_height}`, `${label(FRAME_MODE_LABELS, facts.frame_structure_mode)} · ${facts.slot_count} 槽`];
  if (facts.fps !== undefined) parts.push(`${facts.fps} fps`);
  return parts.join(" · ");
}
</script>

<template>
  <div class="flex flex-col gap-2">
    <div v-if="loading && cards.length === 0" class="loading loading-spinner loading-sm"></div>
    <div v-else-if="cards.length === 0" class="text-sm text-base-content/60">{{ emptyText ?? "没有匹配的资产。" }}</div>
    <div class="grid grid-cols-2 gap-2 lg:grid-cols-3 2xl:grid-cols-4">
      <article
        v-for="card in cards"
        :key="card.asset_id"
        class="card border border-base-300 bg-base-100"
        :class="{ 'ring-2 ring-primary': checked.has(card.asset_id) }"
      >
        <div class="card-body gap-1 p-2">
          <label class="flex cursor-pointer items-start gap-1">
            <input
              type="checkbox"
              class="checkbox checkbox-xs mt-0.5"
              :checked="checked.has(card.asset_id)"
              @change="toggle(card.asset_id)"
            />
            <span class="min-w-0 text-xs break-words">{{ card.title || "（无标题）" }}</span>
          </label>
          <button type="button" class="text-left" title="在整理视图中打开" @click="emit('open', card.asset_id)">
            <Thumbnail
              :preview-ref="card.preview_ref"
              :inline="card.inline_preview"
              :alt="card.title ?? card.asset_id"
              :lazy="true"
            />
          </button>
          <div class="flex flex-wrap items-center gap-1">
            <Badge :text="label(ASSET_CLASS_LABELS, card.asset_class)" tone="ghost" />
            <span class="text-[10px] text-base-content/60">{{ factsText(card) }}</span>
          </div>
          <div class="font-mono text-[10px] text-base-content/40">{{ card.asset_id }}</div>
        </div>
      </article>
    </div>
  </div>
</template>
