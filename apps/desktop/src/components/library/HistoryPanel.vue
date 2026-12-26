<script setup lang="ts">
import { computed, ref } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatTime } from "../../core/format.ts";
import { FIELD_LABELS, SOURCE_KIND_LABELS, UPDATE_STATUS_LABELS, label } from "../../core/labels.ts";
import { FIELD_ORDER, valueText } from "../../core/assets/metadata.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type { ApiError, AssetView, JsonValue, MetadataChange, UpdateMetadataItemResult } from "../../core/types/index.ts";
import { notify } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView }>();
const emit = defineEmits<{ changed: [] }>();

const openRevision = ref<number | null>(null);
const fields = ref<string[]>([...FIELD_ORDER]);
const plan = ref<UpdateMetadataItemResult | null>(null);
const error = ref<ApiError | null>(null);
const busy = ref(false);
const confirming = ref(false);

/** Newest first; `revert` writes a new revision on top of the current one. */
const entries = computed(() =>
  [...(props.asset.metadata.history ?? [])].sort((a, b) => b.revision - a.revision),
);
const currentRevision = computed(() => props.asset.metadata_revision);

/** Added/removed items for string lists, a plain before → after otherwise. */
function diff(change: MetadataChange): { before: string; after: string; added: string[]; removed: string[] } {
  const before = change.before;
  const after = change.after;
  const isList = (value: JsonValue | undefined): value is string[] => Array.isArray(value) && value.every((item) => typeof item === "string");
  if (isList(before) && isList(after)) {
    return {
      before: valueText(before),
      after: valueText(after),
      added: after.filter((item) => !before.includes(item)),
      removed: before.filter((item) => !after.includes(item)),
    };
  }
  return { before: valueText(before), after: valueText(after), added: [], removed: [] };
}

function canRevertTo(revision: number): boolean {
  return revision >= 1 && revision < currentRevision.value;
}

function toggle(revision: number): void {
  if (openRevision.value === revision) {
    openRevision.value = null;
    return;
  }
  openRevision.value = revision;
  fields.value = [...FIELD_ORDER];
  plan.value = null;
  error.value = null;
  confirming.value = false;
}

function revertParams(entry: { revision: number }, dryRun: boolean) {
  return {
    dry_run: dryRun,
    items: [
      {
        asset_id: props.asset.asset_id,
        expected_metadata_revision: currentRevision.value,
        to_revision: entry.revision,
        fields: [...fields.value],
      },
    ],
  };
}

async function dryRun(entry: { revision: number }): Promise<void> {
  busy.value = true;
  error.value = null;
  try {
    const result = await api.revertMetadata(revertParams(entry, true));
    const item = result.items[0];
    plan.value = item ?? null;
    error.value = item && !item.ok ? (item.error ?? null) : null;
  } catch (caught) {
    plan.value = null;
    error.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

async function submit(entry: { revision: number }): Promise<void> {
  if (!plan.value?.ok) return;
  busy.value = true;
  try {
    const result = await api.revertMetadata(revertParams(entry, false), newIdempotencyKey("assets.revert_metadata"));
    const item = result.items[0];
    if (item?.ok) {
      notify({
        kind: "success",
        title: `已回退到修订 ${entry.revision}：${item.changed_fields.map((field) => label(FIELD_LABELS, field)).join("、") || "无字段变化"}`,
      });
      openRevision.value = null;
      plan.value = null;
      emit("changed");
    } else {
      error.value = item?.error ?? null;
    }
  } catch (caught) {
    error.value = normalizeError(caught);
  } finally {
    busy.value = false;
    confirming.value = false;
  }
}
</script>

<template>
  <div class="flex flex-col gap-2 text-sm">
    <div class="text-xs text-base-content/60">
      修订历史逐字段记录前后值。回退不会删除历史，而是以当前修订为前提写入一个新修订，可选只回退部分字段。
    </div>
    <div v-if="entries.length === 0" class="text-base-content/60">没有修订历史。</div>
    <ul class="ml-1 border-l border-base-300">
      <li v-for="entry in entries" :key="entry.revision" class="relative ml-3 pb-3">
        <span class="absolute top-1.5 -left-[5px] h-2.5 w-2.5 rounded-full bg-primary"></span>
        <div class="flex flex-wrap items-center gap-2 text-xs">
          <span class="font-medium">修订 {{ entry.revision }}</span>
          <span class="text-base-content/60">{{ formatTime(entry.at) }}</span>
          <Badge :text="label(SOURCE_KIND_LABELS, entry.source.kind)" tone="ghost" />
          <span v-if="entry.source.principal_id" class="text-base-content/60">{{ entry.source.principal_id }}</span>
          <span v-if="entry.source.policy" class="text-base-content/60">{{ entry.source.policy }}</span>
          <Badge v-if="entry.revision === currentRevision" text="当前" tone="info" />
          <button
            v-if="canRevertTo(entry.revision)"
            type="button"
            class="btn btn-outline btn-xs"
            :disabled="asset.lifecycle.status !== 'active'"
            @click="toggle(entry.revision)"
          >
            回退到此修订
          </button>
        </div>
        <ul class="mt-1 flex flex-col gap-0.5 text-xs">
          <li v-for="change in entry.changes" :key="change.field" class="break-words">
            <span class="text-base-content/60">{{ label(FIELD_LABELS, change.field) }}：</span>
            <span class="text-base-content/50">{{ diff(change).before }}</span>
            <span> → </span>
            <span>{{ diff(change).after }}</span>
            <span v-if="diff(change).added.length" class="text-success">（+{{ diff(change).added.join("、") }}）</span>
            <span v-if="diff(change).removed.length" class="text-error">（−{{ diff(change).removed.join("、") }}）</span>
          </li>
          <li v-if="entry.changes.length === 0" class="text-base-content/50">无字段变化</li>
        </ul>

        <div v-if="openRevision === entry.revision" class="mt-2 flex flex-col gap-2 rounded border border-base-300 bg-base-200 p-2">
          <div class="text-xs text-base-content/60">选择要恢复的字段（恢复为修订 {{ entry.revision }} 时的值）</div>
          <div class="flex flex-wrap gap-x-3 gap-y-1">
            <label v-for="field in FIELD_ORDER" :key="field" class="flex cursor-pointer items-center gap-1 text-xs">
              <input v-model="fields" type="checkbox" :value="field" class="checkbox checkbox-xs" />
              {{ label(FIELD_LABELS, field) }}
            </label>
          </div>
          <div class="flex gap-2">
            <button type="button" class="btn btn-outline btn-xs" :disabled="busy || fields.length === 0" @click="dryRun(entry)">预演回退</button>
            <button
              v-if="plan?.ok && plan.status === 'would_update'"
              type="button"
              class="btn btn-error btn-xs"
              :disabled="busy"
              @click="confirming = true"
            >
              确认回退
            </button>
          </div>
          <div v-if="plan?.ok" class="text-xs">
            预演结果：{{ label(UPDATE_STATUS_LABELS, plan.status) }}
            <span v-if="plan.changed_fields.length">（{{ plan.changed_fields.map((field) => label(FIELD_LABELS, field)).join("、") }}）</span>
          </div>
          <ErrorNotice v-if="error" :error="error" compact />
        </div>
      </li>
    </ul>

    <ConfirmDialog
      :open="confirming"
      title="回退元数据"
      :message="`将以修订 ${currentRevision} 为前提写入一个新修订，把所选字段恢复为修订 ${openRevision} 时的值。历史不会被删除。继续吗？`"
      confirm-label="回退"
      danger
      :busy="busy"
      @confirm="openRevision !== null && submit({ revision: openRevision })"
      @cancel="confirming = false"
    />
  </div>
</template>
