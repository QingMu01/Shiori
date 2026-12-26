<script setup lang="ts">
import { computed, ref } from "vue";

import Badge from "../ui/Badge.vue";
import ConfirmDialog from "../ui/ConfirmDialog.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import { api } from "../../core/api.ts";
import { formatNumber } from "../../core/format.ts";
import { FIELD_LABELS, label } from "../../core/labels.ts";
import { suggestionPatch, valueText } from "../../core/assets/metadata.ts";
import { newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  AssetView,
  JsonValue,
  MachineSuggestions,
  SemanticSuggestion,
  UpdateMetadataItemResult,
} from "../../core/types/index.ts";
import { notify } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView; suggestions: MachineSuggestions | null }>();
const emit = defineEmits<{ changed: [] }>();

type SuggestionField = "summary" | "description" | "tags" | "applicable_scenes" | "avoid_scenes";
const SUGGESTION_FIELDS: readonly SuggestionField[] = ["summary", "description", "tags", "applicable_scenes", "avoid_scenes"];
const NO_SUGGESTION = "（无建议）";

const busy = ref(false);
const error = ref<ApiError | null>(null);
const overwrite = ref<{ fields: SuggestionField[] } | null>(null);
const showHints = ref(false);

const semantic = computed(() => props.suggestions?.semantic ?? null);
const hasSuggestion = computed(() => semantic.value !== null);

function suggestionText(field: SuggestionField): string {
  const value = semantic.value ? semantic.value[field] : undefined;
  return value === undefined || (Array.isArray(value) && value.length === 0) ? NO_SUGGESTION : valueText(value);
}

function currentText(field: string): string {
  const value = (props.asset.metadata.fields as Record<string, JsonValue | undefined>)[field];
  return valueText(value);
}

function isMissing(field: string): boolean {
  return currentText(field) === "（缺失）";
}

/** Fields that carry a value written by an AI session or auto-promotion. */
const unreviewedFields = computed(() => {
  const sources = props.asset.metadata.field_sources ?? {};
  return Object.keys(sources).filter(
    (field) => sources[field]?.review_status === "unreviewed" && !isMissing(field),
  );
});

function report(item: UpdateMetadataItemResult | undefined): void {
  if (!item) return;
  if (item.ok) {
    const changed = item.changed_fields.map((field) => label(FIELD_LABELS, field)).join("、");
    notify({ kind: "success", title: changed ? `已写入 ${changed}` : "没有字段需要写入" });
  } else if (item.error) {
    error.value = item.error;
  }
}

/** Adopting writes through `assets.update_metadata` as the admin principal. */
async function write(fields: SuggestionField[], fillOnly: boolean): Promise<void> {
  if (!semantic.value) return;
  busy.value = true;
  error.value = null;
  try {
    const result = await api.updateMetadata(
      {
        items: [
          {
            asset_id: props.asset.asset_id,
            expected_metadata_revision: props.asset.metadata_revision,
            expected_version: props.asset.current_version_id,
            // `merge` is the contract default, so only the opt-in mode is sent.
            ...(fillOnly ? { mode: "fill_missing" } : {}),
            patch: suggestionPatch(semantic.value, fields),
          },
        ],
      },
      newIdempotencyKey("assets.update_metadata"),
    );
    report(result.items[0]);
    emit("changed");
  } catch (caught) {
    error.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

function adopt(field: SuggestionField): void {
  if (isMissing(field)) {
    void write([field], false);
  } else {
    overwrite.value = { fields: [field] };
  }
}

function adoptAllMissing(): void {
  void write(
    SUGGESTION_FIELDS.filter((field) => suggestionText(field) !== NO_SUGGESTION),
    true,
  );
}

async function confirmOverwrite(): Promise<void> {
  const target = overwrite.value;
  overwrite.value = null;
  if (target) await write(target.fields, false);
}

async function reviewUnreviewed(): Promise<void> {
  busy.value = true;
  error.value = null;
  try {
    const result = await api.reviewMetadata(
      {
        items: [
          {
            asset_id: props.asset.asset_id,
            expected_metadata_revision: props.asset.metadata_revision,
            fields: unreviewedFields.value,
          },
        ],
      },
      newIdempotencyKey("assets.review_metadata"),
    );
    const item = result.items[0];
    if (item?.ok) notify({ kind: "success", title: `已复核 ${item.fields.length} 个字段` });
    else if (item?.error) error.value = item.error;
    emit("changed");
  } catch (caught) {
    error.value = normalizeError(caught);
  } finally {
    busy.value = false;
  }
}

type StageKey = "start_frame" | "peak_frame" | "fade_frame";
const STAGE_KEYS: readonly StageKey[] = ["start_frame", "peak_frame", "fade_frame"];

function hintText(hints: NonNullable<SemanticSuggestion["stage_hints"]>): string {
  const names: Record<StageKey, string> = { start_frame: "起始", peak_frame: "峰值", fade_frame: "消散" };
  return STAGE_KEYS
    .filter((key) => hints[key] !== undefined)
    .map((key) => `${names[key]}=${String(hints[key])}`)
    .join(" · ");
}
</script>

<template>
  <div class="flex flex-col gap-2 text-sm">
    <div class="text-xs text-base-content/60">
      机器建议属于派生层，永远不会自动变成权威字段；采纳会以管理员身份通过 <code class="rounded bg-base-200 px-1">assets.update_metadata</code> 显式写入并留下修订历史。
    </div>

    <div v-if="!hasSuggestion" class="text-base-content/60">
      当前版本没有有效的语义建议。
      <span v-if="suggestions?.ocr_frame_count" class="ml-1">（已有 {{ suggestions.ocr_frame_count }} 帧画面文字结果）</span>
    </div>

    <template v-else-if="semantic">
      <div class="flex flex-wrap items-center gap-2 text-xs">
        <Badge :text="semantic.coverage === 'full' ? '完整覆盖' : '部分覆盖'" :tone="semantic.coverage === 'full' ? 'success' : 'warning'" />
        <span v-if="semantic.confidence !== undefined">置信度 {{ Math.round(semantic.confidence * 100) }}%</span>
        <span>看过 {{ formatNumber(semantic.frames_seen.length) }} 帧</span>
        <span v-if="suggestions?.source" class="text-base-content/60">
          {{ suggestions.source.provider_id }} · {{ suggestions.source.model }} · {{ suggestions.source.model_version }}
        </span>
        <button v-if="semantic.stage_hints" type="button" class="btn btn-ghost btn-xs" @click="showHints = !showHints">
          阶段提示
        </button>
      </div>
      <div v-if="showHints && semantic.stage_hints" class="text-xs text-base-content/70">
        {{ hintText(semantic.stage_hints) }}（帧键或联络表编号）
      </div>

      <div class="overflow-auto">
        <table class="table table-xs">
          <thead>
            <tr>
              <th>字段</th>
              <th>建议</th>
              <th>当前</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="field in SUGGESTION_FIELDS" :key="field">
              <td class="whitespace-nowrap">{{ label(FIELD_LABELS, field) }}</td>
              <td class="max-w-48 text-xs whitespace-pre-wrap break-words" :class="{ 'text-base-content/50': suggestionText(field) === '（无建议）' }">
                {{ suggestionText(field) }}
              </td>
              <td class="max-w-40 text-xs whitespace-pre-wrap break-words" :class="{ 'text-base-content/50': isMissing(field) }">{{ currentText(field) }}</td>
              <td>
                <button
                  type="button"
                  class="btn btn-ghost btn-xs"
                  :disabled="busy || suggestionText(field) === '（无建议）' || asset.lifecycle.status !== 'active'"
                  :title="isMissing(field) ? '写入该字段' : '当前字段已有值，采纳会覆盖它（可从历史回退）'"
                  @click="adopt(field)"
                >
                  采纳
                </button>
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <div class="flex flex-wrap gap-2">
        <button type="button" class="btn btn-outline btn-xs" :disabled="busy || asset.lifecycle.status !== 'active'" @click="adoptAllMissing">
          仅补齐全部缺失字段
        </button>
        <button
          type="button"
          class="btn btn-outline btn-xs"
          :disabled="busy || unreviewedFields.length === 0"
          :title="unreviewedFields.map((f) => label(FIELD_LABELS, f)).join('、')"
          @click="reviewUnreviewed"
        >
          复核全部未复核字段（{{ unreviewedFields.length }}）
        </button>
      </div>
    </template>

    <ErrorNotice v-if="error" :error="error" title="写入建议失败" compact />

    <ConfirmDialog
      :open="overwrite !== null"
      title="覆盖已有值"
      :message="`以下字段已有权威值，采纳建议会覆盖它们（可在修订历史中回退）：${(overwrite?.fields ?? []).map((f) => label(FIELD_LABELS, f)).join('、')}。继续吗？`"
      confirm-label="覆盖写入"
      danger
      :busy="busy"
      @confirm="confirmOverwrite"
      @cancel="overwrite = null"
    />
  </div>
</template>
