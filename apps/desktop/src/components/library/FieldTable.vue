<script setup lang="ts">
import { computed } from "vue";

import Badge from "../ui/Badge.vue";
import { formatTime } from "../../core/format.ts";
import {
  FIELD_LABELS,
  FIELD_POLICY_MODE_LABELS,
  REVIEW_LABELS,
  SOURCE_KIND_LABELS,
  label,
} from "../../core/labels.ts";
import { FIELD_ORDER, currentFieldText, valueText } from "../../core/assets/metadata.ts";
import type { AssetView, FieldPolicy, FieldSource, MetadataFields } from "../../core/types/index.ts";
import { collectionName } from "../../stores/collections.ts";

const props = defineProps<{
  asset: AssetView;
  /** `null` while the running Core does not provide the field policy methods. */
  policies: FieldPolicy[] | null;
}>();

const emit = defineEmits<{ review: [field: string]; edit: [] }>();

const rows = computed(() => {
  const fields = props.asset.metadata.fields;
  const sources = props.asset.metadata.field_sources ?? {};
  return [...FIELD_ORDER, "collections"].map((field) => {
    const source: FieldSource | undefined = sources[field];
    const policy = props.policies?.find((item) => item.field === field);
    const missing =
      field === "collections"
        ? (fields.collections ?? []).length === 0
        : valueText(fields[field as keyof MetadataFields]) === "（缺失）";
    return { field, source, policy, missing };
  });
});

function valueFor(field: string): string {
  if (field === "collections") {
    const ids = props.asset.metadata.fields.collections ?? [];
    return ids.length === 0 ? "（缺失）" : ids.map((id) => collectionName(id)).join("、");
  }
  return currentFieldText(props.asset, field);
}

function sourceText(source: FieldSource): string {
  const parts = [formatTime(source.written_at)];
  if (source.principal_id) parts.push(source.principal_id);
  if (source.adapter) parts.push(source.adapter);
  return parts.join(" · ");
}

function policyText(policy: FieldPolicy | undefined): string {
  if (!policy) return "";
  return policy.mode === "restricted"
    ? `受限（${policy.allowed_kinds.map((kind) => label(SOURCE_KIND_LABELS, kind)).join("、") || "仅管理员"}）`
    : label(FIELD_POLICY_MODE_LABELS, policy.mode);
}
</script>

<template>
  <div class="overflow-auto">
    <div class="mb-1 flex items-center justify-between gap-2">
      <span class="text-xs text-base-content/60">每个字段的值、来源、写入时间与复核状态；受限策略只约束 data 通道。</span>
      <button type="button" class="btn btn-outline btn-xs shrink-0" @click="emit('edit')">编辑</button>
    </div>
    <table class="table table-xs">
      <thead>
        <tr>
          <th class="w-16">字段</th>
          <th>值</th>
          <th class="w-48">来源 · 复核 · 策略</th>
          <th class="w-12"></th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="row in rows" :key="row.field">
          <td class="whitespace-nowrap align-top">{{ label(FIELD_LABELS, row.field) }}</td>
          <td class="max-w-56 text-xs whitespace-pre-wrap break-words align-top" :class="{ 'text-base-content/50': row.missing }">
            {{ valueFor(row.field) }}
          </td>
          <td class="align-top">
            <template v-if="row.source">
              <div class="flex flex-wrap gap-1">
                <Badge :text="label(SOURCE_KIND_LABELS, row.source.kind)" tone="ghost" />
                <Badge
                  :text="label(REVIEW_LABELS, row.source.review_status ?? 'accepted')"
                  :tone="row.source.review_status === 'unreviewed' ? 'warning' : 'success'"
                />
                <Badge v-if="row.policy" :text="policyText(row.policy)" :tone="row.policy.mode === 'restricted' ? 'error' : 'ghost'" />
                <Badge v-if="row.source.policy" :text="row.source.policy" tone="info" />
                <Badge v-if="row.source.promotion_batch" :text="`批次 ${row.source.promotion_batch.slice(0, 8)}`" tone="info" />
              </div>
              <div class="mt-0.5 text-xs whitespace-nowrap text-base-content/60">{{ sourceText(row.source) }}</div>
              <div v-if="row.source.reviewed_at" class="text-xs text-base-content/60">
                复核人 {{ row.source.reviewer_id }} · {{ formatTime(row.source.reviewed_at) }}
              </div>
            </template>
            <span v-else class="text-base-content/50">—</span>
          </td>
          <td class="align-top">
            <button
              v-if="row.field !== 'collections' && row.source && !row.missing"
              type="button"
              class="btn btn-ghost btn-xs whitespace-nowrap"
              title="以人类管理员身份确认该字段已复核（不改变字段值与修订号）"
              @click="emit('review', row.field)"
            >
              复核
            </button>
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
