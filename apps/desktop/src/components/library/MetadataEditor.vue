<script setup lang="ts">
import { computed, reactive, ref, shallowRef, watch } from "vue";

import Badge from "../ui/Badge.vue";
import ErrorNotice from "../ui/ErrorNotice.vue";
import {
  buildPatch,
  draftFromAsset,
  isPatchEmpty,
  valueText,
  WRITABLE_RELATION_KINDS,
  type MetadataDraft,
} from "../../core/assets/metadata.ts";
import {
  buildMergeChoices,
  conflictValueText,
  initialConflictDecisions,
  type ConflictDecisionDraft,
} from "../../core/assets/metadataMerge.ts";
import { FIELD_LABELS, RELATION_LABELS, UPDATE_STATUS_LABELS, label } from "../../core/labels.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  AssetView,
  JsonObject,
  MergeDecision,
  MetadataFields,
  MetadataMergeChoice,
  MetadataMergeConflict,
  MetadataMergeParams,
  MetadataMergeResult,
  MetadataPatch,
  UpdateMetadataItemResult,
  WritableRelationKind,
} from "../../core/types/index.ts";
import { api } from "../../core/api.ts";
import { notify } from "../../stores/notice.ts";

const props = defineProps<{ asset: AssetView; editSignal?: number }>();

/** `changed`: a write landed, the parent should re-read the asset. `rebase`: the operator asked to re-read. */
const emit = defineEmits<{ changed: []; rebase: [] }>();

const editing = ref(false);
const draft = reactive<MetadataDraft>(draftFromAsset(props.asset));
// The revision the draft was started from. It is sent as the precondition so
// a concurrent writer cannot be overwritten silently.
const baseRevision = ref(props.asset.metadata_revision);
const baseVersionId = ref(props.asset.current_version_id);
// Fields as of `baseRevision`; patches and three-way merges are relative to this
// snapshot, not to whatever `props.asset` was reloaded to in the meantime.
const baseFields = ref<MetadataFields>(cloneFields(props.asset.metadata.fields));
const mode = ref<"merge" | "fill_missing">("merge");
const checkVersion = ref(true);
const plan = ref<UpdateMetadataItemResult | null>(null);
/** Serialized patch the plan was made for; any later edit invalidates the plan. */
const plannedPatch = ref<string | null>(null);
const outcome = ref<UpdateMetadataItemResult | null>(null);
const itemError = ref<ApiError | null>(null);
const staleBase = ref(false);
const rebasePending = ref(false);
const idempotencyKey = ref("");
const busy = ref(false);
const newRelationKind = ref<WritableRelationKind>("references");
const newRelationId = ref("");
const mergeConflicts = shallowRef<MetadataMergeConflict[]>([]);
const mergeDrafts = reactive<Record<string, ConflictDecisionDraft>>({});
const mergePreview = shallowRef<MetadataMergeResult | null>(null);
const mergePreviewSignature = ref<string | null>(null);
const mergeBusy = ref(false);
const mergeError = ref<ApiError | null>(null);
const mergeManualError = ref<string | null>(null);

function cloneFields(fields: MetadataFields): MetadataFields {
  return JSON.parse(JSON.stringify(fields)) as MetadataFields;
}

function resetMergeState(): void {
  mergeConflicts.value = [];
  for (const key of Object.keys(mergeDrafts)) delete mergeDrafts[key];
  mergePreview.value = null;
  mergePreviewSignature.value = null;
  mergeError.value = null;
  mergeManualError.value = null;
}

const patch = computed<MetadataPatch>(() => buildPatch(draft, baseFields.value));
const patchEmpty = computed(() => isPatchEmpty(patch.value));
const editableRelations = computed(() => draft.relations.filter((relation) => relation.kind !== "derived_from"));
const readOnlyRelations = computed(() => draft.relations.filter((relation) => relation.kind === "derived_from"));

watch(
  () => props.asset.asset_id,
  () => {
    editing.value = false;
    Object.assign(draft, draftFromAsset(props.asset));
    baseRevision.value = props.asset.metadata_revision;
    baseVersionId.value = props.asset.current_version_id;
    baseFields.value = cloneFields(props.asset.metadata.fields);
    plan.value = null;
    outcome.value = null;
    itemError.value = null;
    staleBase.value = false;
    resetMergeState();
  },
);

// The parent replaces the asset object on every re-read, so object identity
// tells a re-read apart from "nothing happened".
watch(
  () => props.asset,
  (current) => {
    if (!editing.value) return;
    if (rebasePending.value) {
      // Explicit re-read: keep what the operator typed, but diff it against
      // the values that are current now.
      rebasePending.value = false;
      baseRevision.value = current.metadata_revision;
      baseVersionId.value = current.current_version_id;
      baseFields.value = cloneFields(current.metadata.fields);
      plan.value = null;
      plannedPatch.value = null;
      outcome.value = null;
      itemError.value = null;
      staleBase.value = false;
      resetMergeState();
      return;
    }
    // The asset moved underneath an open edit. Keep the old precondition so
    // Core reports the conflict instead of overwriting the other writer.
    staleBase.value =
      current.metadata_revision !== baseRevision.value || current.current_version_id !== baseVersionId.value;
  },
);

// Another panel (the field table) asks to open the editor.
watch(
  () => props.editSignal,
  () => {
    if (!editing.value && props.asset.lifecycle.status === "active") startEditing();
  },
);

function startEditing(): void {
  Object.assign(draft, draftFromAsset(props.asset));
  baseRevision.value = props.asset.metadata_revision;
  baseVersionId.value = props.asset.current_version_id;
  baseFields.value = cloneFields(props.asset.metadata.fields);
  mode.value = "merge";
  plan.value = null;
  outcome.value = null;
  itemError.value = null;
  staleBase.value = false;
  resetMergeState();
  editing.value = true;
}

function cancelEditing(): void {
  editing.value = false;
  plan.value = null;
  outcome.value = null;
  itemError.value = null;
  resetMergeState();
}

/** One `assets.update_metadata` item; `merge` is the contract default and is left out. */
function item() {
  return {
    asset_id: props.asset.asset_id,
    expected_metadata_revision: baseRevision.value,
    ...(checkVersion.value ? { expected_version: baseVersionId.value } : {}),
    ...(mode.value === "fill_missing" ? { mode: mode.value } : {}),
    patch: JSON.parse(JSON.stringify(patch.value)) as MetadataPatch,
  };
}

function applyItem(result: { items: UpdateMetadataItemResult[] }): UpdateMetadataItemResult {
  const first = result.items[0];
  if (!first) throw makeError("internal", "Core 返回了空的条目列表。", { reason: "empty_items" });
  return first;
}

async function dryRun(): Promise<void> {
  busy.value = true;
  outcome.value = null;
  try {
    const result = await api.updateMetadata({ dry_run: true, items: [item()] });
    const first = applyItem(result);
    plan.value = first;
    itemError.value = first.ok ? null : (first.error ?? null);
    if (first.ok) {
      // The key belongs to this plan; dry runs do not consume it.
      idempotencyKey.value = newIdempotencyKey("assets.update_metadata");
      plannedPatch.value = JSON.stringify(patch.value);
    }
  } catch (error) {
    plan.value = null;
    itemError.value = normalizeError(error);
  } finally {
    busy.value = false;
  }
}

async function commit(): Promise<void> {
  if (!plan.value?.ok) return;
  busy.value = true;
  try {
    const result = await api.updateMetadata({ dry_run: false, items: [item()] }, idempotencyKey.value);
    const first = applyItem(result);
    outcome.value = first;
    itemError.value = first.ok ? null : (first.error ?? null);
    if (first.ok) {
      notify({
        kind: "success",
        title: `${label(UPDATE_STATUS_LABELS, first.status)}${first.metadata_revision ? `，当前修订 ${first.metadata_revision}` : ""}`,
      });
      editing.value = false;
      plan.value = null;
      plannedPatch.value = null;
      emit("changed");
    }
  } catch (error) {
    itemError.value = normalizeError(error);
  } finally {
    busy.value = false;
  }
}

function requestRebase(): void {
  rebasePending.value = true;
  emit("rebase");
}

/** Values Core returned with `stale_revision`, for side-by-side comparison. */
const currentValues = computed(() => {
  const error = itemError.value;
  if (!error || error.code !== "stale_revision") return null;
  const current = error.details.current;
  if (typeof current !== "object" || current === null) return null;
  const record = current as JsonObject;
  const metadata = record.metadata;
  const fields = typeof metadata === "object" && metadata !== null ? (metadata as JsonObject).fields : undefined;
  const values: Record<string, string> = {};
  if (typeof fields === "object" && fields !== null) {
    for (const [key, value] of Object.entries(fields)) values[key] = valueText(value);
  }
  return { revision: typeof record.metadata_revision === "number" ? record.metadata_revision : undefined, values };
});

/** Revision Core reported with the stale_revision error, or the latest prop. */
function staleCurrentRevision(): number {
  const current = itemError.value?.details.current;
  if (typeof current === "object" && current !== null) {
    const record = current as JsonObject;
    if (typeof record.metadata_revision === "number") return record.metadata_revision;
  }
  return props.asset.metadata_revision;
}

function mergeSignature(): string {
  return JSON.stringify({ patch: patch.value, drafts: mergeDrafts });
}

function mergeChoicesOrError(): { ok: true; choices: MetadataMergeChoice[] } | { ok: false } {
  const built = buildMergeChoices(mergeConflicts.value, mergeDrafts);
  if (!built.ok) {
    mergeManualError.value = built.error;
    return { ok: false };
  }
  mergeManualError.value = null;
  return built;
}

/** Ask Core for conflicts (without choices) or preview a resolved merge. */
async function runMergeDryRun(withChoices: boolean): Promise<void> {
  if (patchEmpty.value) return;
  let choices: MetadataMergeChoice[] | undefined;
  if (withChoices) {
    const built = mergeChoicesOrError();
    if (!built.ok) return;
    choices = built.choices;
  }
  mergeBusy.value = true;
  mergeError.value = null;
  try {
    const params: MetadataMergeParams = {
      asset_id: props.asset.asset_id,
      base_revision: baseRevision.value,
      expected_revision: staleCurrentRevision(),
      patch: JSON.parse(JSON.stringify(patch.value)) as MetadataPatch,
      dry_run: true,
    };
    if (choices) params.choices = choices;
    const result = await api.mergeMetadata(params);
    if (result.status === "needs_resolution") {
      mergeConflicts.value = result.conflicts;
      const next = initialConflictDecisions(result.conflicts);
      for (const field of Object.keys(next)) {
        if (mergeDrafts[field]) next[field] = mergeDrafts[field];
      }
      for (const key of Object.keys(mergeDrafts)) {
        if (!(key in next)) delete mergeDrafts[key];
      }
      Object.assign(mergeDrafts, next);
      mergePreview.value = null;
      mergePreviewSignature.value = null;
      return;
    }
    if (result.status === "would_merge") {
      mergePreview.value = result;
      mergePreviewSignature.value = mergeSignature();
    } else {
      mergePreview.value = result;
      mergePreviewSignature.value = null;
    }
  } catch (error) {
    const caught = normalizeError(error);
    if (caught.code === "stale_revision") {
      itemError.value = caught;
      mergeConflicts.value = [];
      mergePreview.value = null;
      mergePreviewSignature.value = null;
    } else {
      mergeError.value = caught;
    }
  } finally {
    mergeBusy.value = false;
  }
}

async function startMerge(): Promise<void> {
  resetMergeState();
  await runMergeDryRun(false);
}

async function commitMerge(): Promise<void> {
  const preview = mergePreview.value;
  if (!preview || preview.status !== "would_merge") return;
  if (mergePreviewSignature.value !== mergeSignature()) return;
  let choices: MetadataMergeChoice[] | undefined;
  if (mergeConflicts.value.length > 0) {
    const built = mergeChoicesOrError();
    if (!built.ok) return;
    choices = built.choices;
  }
  mergeBusy.value = true;
  mergeError.value = null;
  try {
    const params: MetadataMergeParams = {
      asset_id: props.asset.asset_id,
      base_revision: baseRevision.value,
      expected_revision: preview.expected_revision,
      patch: JSON.parse(JSON.stringify(patch.value)) as MetadataPatch,
      dry_run: false,
    };
    if (choices) params.choices = choices;
    const result = await api.mergeMetadata(params, newIdempotencyKey("assets.merge_metadata"));
    if (result.status === "merged") {
      notify({
        kind: "success",
        title: `已合并元数据${result.revision ? `，当前修订 ${result.revision}` : ""}`,
      });
      editing.value = false;
      plan.value = null;
      plannedPatch.value = null;
      outcome.value = null;
      itemError.value = null;
      resetMergeState();
      emit("changed");
      return;
    }
    if (result.status === "no_changes") {
      notify({ kind: "info", title: "合并结果没有字段变化" });
      resetMergeState();
      emit("changed");
      return;
    }
    mergePreview.value = null;
    mergePreviewSignature.value = null;
    mergeError.value = makeError("internal", `合并返回了未预期的状态：${result.status}`);
  } catch (error) {
    const caught = normalizeError(error);
    if (caught.code === "stale_revision") {
      itemError.value = caught;
      mergeConflicts.value = [];
      mergePreview.value = null;
      mergePreviewSignature.value = null;
    } else {
      mergeError.value = caught;
    }
  } finally {
    mergeBusy.value = false;
  }
}

function setMergeDecision(field: string, decision: MergeDecision): void {
  const draft = mergeDrafts[field];
  if (draft) draft.decision = decision;
}

const mergePreviewReady = computed(
  () => mergePreview.value?.status === "would_merge" && mergePreviewSignature.value === mergeSignature(),
);

function addRelation(): void {
  const assetId = newRelationId.value.trim();
  if (!assetId) return;
  if (!draft.relations.some((relation) => relation.kind === newRelationKind.value && relation.asset_id === assetId)) {
    draft.relations.push({ kind: newRelationKind.value, asset_id: assetId });
  }
  newRelationId.value = "";
}

function removeRelation(index: number): void {
  const target = editableRelations.value[index];
  if (!target) return;
  const at = draft.relations.findIndex((relation) => relation === target || (relation.kind === target.kind && relation.asset_id === target.asset_id));
  if (at >= 0) draft.relations.splice(at, 1);
}

function fieldList(fields: readonly string[] | undefined): string {
  return (fields ?? []).map((field) => label(FIELD_LABELS, field)).join("、");
}

const planChangedText = computed(() => (plan.value ? fieldList(plan.value.changed_fields) : ""));
const planSkippedText = computed(() => fieldList(plan.value?.skipped_fields));
const isStaleRevision = computed(() => itemError.value?.code === "stale_revision");
const isStaleVersion = computed(() => itemError.value?.code === "stale_version");
// The commit must send exactly the patch that was previewed.
const planMatches = computed(() => plannedPatch.value !== null && plannedPatch.value === JSON.stringify(patch.value));
const canCommit = computed(() => plan.value?.ok === true && planMatches.value && !patchEmpty.value);
</script>

<template>
  <div class="flex flex-col gap-3">
    <div v-if="!editing" class="flex items-center justify-between gap-2">
      <span class="text-xs text-base-content/60">修改以补丁提交：先预演（dry_run）查看拟改字段，再正式写入。</span>
      <button type="button" class="btn btn-outline btn-sm" :disabled="asset.lifecycle.status !== 'active'" @click="startEditing">
        开始编辑
      </button>
    </div>

    <div v-else class="flex flex-col gap-2">
      <div class="text-xs text-base-content/60">
        基于修订 <span class="font-mono">{{ baseRevision }}</span> 与版本 <span class="font-mono">{{ baseVersionId.slice(0, 8) }}</span>
        <span v-if="staleBase" class="text-warning">（资产已变化：提交会得到修订冲突）</span>
      </div>
      <div class="grid gap-2 sm:grid-cols-2">
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">标题</span>
          <input v-model="draft.title" class="input input-sm" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">分类</span>
          <input v-model="draft.category" class="input input-sm" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">系列</span>
          <input v-model="draft.series" class="input input-sm" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">摘要</span>
          <textarea v-model="draft.summary" class="textarea textarea-sm" rows="2" />
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-xs text-base-content/60">描述</span>
          <textarea v-model="draft.description" class="textarea textarea-sm" rows="4" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">适用场景（每行一个）</span>
          <textarea v-model="draft.applicable_scenes" class="textarea textarea-sm font-mono" rows="3" />
        </label>
        <label class="form-control">
          <span class="mb-1 text-xs text-base-content/60">不适用场景（每行一个）</span>
          <textarea v-model="draft.avoid_scenes" class="textarea textarea-sm font-mono" rows="3" />
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-xs text-base-content/60">备注</span>
          <textarea v-model="draft.notes" class="textarea textarea-sm" rows="2" />
        </label>
        <label class="form-control sm:col-span-2">
          <span class="mb-1 text-xs text-base-content/60">标签（每行一个；Core 会按受控词表别名归一化）</span>
          <textarea v-model="draft.tags" class="textarea textarea-sm font-mono" rows="3" />
        </label>
      </div>

      <div class="rounded border border-base-300 p-2 text-sm">
        <div class="mb-1 text-xs text-base-content/60">资产关系</div>
        <div class="flex flex-col gap-1">
          <div v-for="(relation, index) in editableRelations" :key="`${relation.kind}:${relation.asset_id}`" class="flex items-center gap-2 text-xs">
            <Badge :text="label(RELATION_LABELS, relation.kind)" tone="ghost" />
            <span class="font-mono">{{ relation.asset_id }}</span>
            <button type="button" class="btn btn-ghost btn-xs" @click="removeRelation(index)">移除</button>
          </div>
          <div v-for="relation in readOnlyRelations" :key="`${relation.kind}:${relation.asset_id}`" class="flex items-center gap-2 text-xs text-base-content/60">
            <Badge :text="label(RELATION_LABELS, relation.kind)" tone="info" />
            <span class="font-mono">{{ relation.asset_id }}</span>
            <span>（由另存操作写入，不可在此修改）</span>
          </div>
          <div class="flex items-center gap-2">
            <select v-model="newRelationKind" class="select select-xs">
              <option v-for="kind in WRITABLE_RELATION_KINDS" :key="kind" :value="kind">{{ label(RELATION_LABELS, kind) }}</option>
            </select>
            <input v-model="newRelationId" class="input input-xs w-64 font-mono" placeholder="目标资产 ID" />
            <button type="button" class="btn btn-xs" @click="addRelation">添加关系</button>
          </div>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-4 text-sm">
        <label class="flex cursor-pointer items-center gap-2">
          <input v-model="mode" type="radio" value="merge" class="radio radio-xs" />
          合并（补丁字段替换）
        </label>
        <label class="flex cursor-pointer items-center gap-2" title="只写入当前缺失的字段，已有值保持不变">
          <input v-model="mode" type="radio" value="fill_missing" class="radio radio-xs" />
          仅补缺失
        </label>
        <label class="flex cursor-pointer items-center gap-2">
          <input v-model="checkVersion" type="checkbox" class="checkbox checkbox-xs" />
          同时校验版本（expected_version）
        </label>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <button type="button" class="btn btn-outline btn-sm" :disabled="busy || patchEmpty" @click="dryRun">
          预演（dry_run）
        </button>
        <button type="button" class="btn btn-primary btn-sm" :disabled="busy || !canCommit" @click="commit">
          正式提交
        </button>
        <button type="button" class="btn btn-ghost btn-sm" :disabled="busy" @click="cancelEditing">取消编辑</button>
        <span v-if="patchEmpty" class="text-xs text-base-content/60">尚未修改任何字段</span>
        <span v-else-if="plan && !planMatches" class="text-xs text-warning">补丁在预演后又有变化，请重新预演</span>
      </div>

      <div v-if="plan" class="rounded bg-base-200 p-2 text-sm">
        <div class="flex flex-wrap items-center gap-2">
          <span>预演结果：</span>
          <Badge :text="label(UPDATE_STATUS_LABELS, plan.status)" :tone="plan.status === 'would_update' ? 'info' : 'ghost'" />
          <span v-if="planChangedText">拟改字段：{{ planChangedText }}</span>
          <span v-else>没有字段会变化</span>
        </div>
        <div v-if="planSkippedText" class="text-xs text-base-content/70">将跳过（已有值）：{{ planSkippedText }}</div>
      </div>

      <div v-if="itemError" class="flex flex-col gap-2">
        <ErrorNotice :error="itemError" :title="isStaleRevision ? '修订冲突' : isStaleVersion ? '版本已变化' : '提交被拒绝'" />
        <div v-if="currentValues" class="rounded border border-warning bg-warning/10 p-2 text-sm">
          <div class="mb-1 font-medium">Core 返回的当前值（修订 {{ currentValues.revision ?? "—" }}）</div>
          <div class="overflow-x-auto">
            <table class="table table-xs">
              <tbody>
                <tr v-for="(value, field) in currentValues.values" :key="field">
                  <td class="whitespace-nowrap">{{ label(FIELD_LABELS, field) }}</td>
                  <td class="whitespace-pre-wrap break-words text-xs">{{ value }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div class="mt-1 text-xs text-base-content/70">
            重新读取后，你填写的修改会保留，并与这些当前值重新比较；仍想覆盖的字段会再次出现在补丁中。
          </div>
        </div>
        <div v-if="isStaleRevision || isStaleVersion" class="flex gap-2">
          <button type="button" class="btn btn-warning btn-sm" :disabled="busy" @click="requestRebase">重新读取后在当前值上重填</button>
          <button type="button" class="btn btn-ghost btn-sm" :disabled="busy" @click="cancelEditing">放弃我的修改</button>
        </div>
        <div v-if="isStaleRevision" class="flex flex-col gap-2 rounded border border-warning bg-warning/10 p-2 text-sm">
          <div>
            可基于基线修订 <span class="font-mono">{{ baseRevision }}</span> 与当前修订
            <span class="font-mono">{{ staleCurrentRevision() }}</span> 做三方合并：Core 负责合并判定、字段策略与校验。
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <button type="button" class="btn btn-warning btn-sm" :disabled="busy || mergeBusy || patchEmpty" @click="startMerge">
              合并我的修改（三方合并）
            </button>
            <span v-if="patchEmpty" class="text-xs text-base-content/60">尚未修改任何字段</span>
          </div>
          <ErrorNotice v-if="mergeError" :error="mergeError" title="合并失败" compact />
          <div v-if="mergeManualError" class="text-xs text-error">{{ mergeManualError }}</div>
          <div v-if="mergeConflicts.length > 0" class="flex flex-col gap-2">
            <div class="text-xs text-base-content/70">冲突字段（{{ mergeConflicts.length }}）：选择保留本地、当前或人工合并值；人工值按 JSON 填写，null 表示清空。</div>
            <div v-for="conflict in mergeConflicts" :key="conflict.field" class="rounded border border-base-300 bg-base-100 p-2">
              <div class="mb-1 font-medium">{{ label(FIELD_LABELS, conflict.field) }}</div>
              <div class="overflow-x-auto">
                <table class="table table-xs">
                  <thead>
                    <tr>
                      <th>基线</th>
                      <th>我的修改</th>
                      <th>当前权威</th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr>
                      <td class="whitespace-pre-wrap break-words text-xs">{{ conflictValueText(conflict.base) }}</td>
                      <td class="whitespace-pre-wrap break-words text-xs">{{ conflictValueText(conflict.local) }}</td>
                      <td class="whitespace-pre-wrap break-words text-xs">{{ conflictValueText(conflict.current) }}</td>
                    </tr>
                  </tbody>
                </table>
              </div>
              <div v-if="mergeDrafts[conflict.field]" class="mt-1 flex flex-col gap-1">
                <div class="flex flex-wrap items-center gap-3 text-xs">
                  <label class="flex cursor-pointer items-center gap-1">
                    <input
                      type="radio"
                      class="radio radio-xs"
                      :checked="mergeDrafts[conflict.field].decision === 'local'"
                      @change="setMergeDecision(conflict.field, 'local')"
                    />
                    采用我的修改
                  </label>
                  <label class="flex cursor-pointer items-center gap-1">
                    <input
                      type="radio"
                      class="radio radio-xs"
                      :checked="mergeDrafts[conflict.field].decision === 'current'"
                      @change="setMergeDecision(conflict.field, 'current')"
                    />
                    保留当前权威
                  </label>
                  <label class="flex cursor-pointer items-center gap-1">
                    <input
                      type="radio"
                      class="radio radio-xs"
                      :checked="mergeDrafts[conflict.field].decision === 'manual'"
                      @change="setMergeDecision(conflict.field, 'manual')"
                    />
                    人工合并值（JSON）
                  </label>
                </div>
                <textarea
                  v-if="mergeDrafts[conflict.field].decision === 'manual'"
                  v-model="mergeDrafts[conflict.field].manual"
                  class="textarea textarea-xs font-mono"
                  rows="2"
                  spellcheck="false"
                />
              </div>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <button type="button" class="btn btn-outline btn-xs" :disabled="mergeBusy" @click="runMergeDryRun(true)">
                预演合并结果
              </button>
            </div>
          </div>
          <div v-if="mergePreview?.status === 'would_no_changes'" class="text-xs text-base-content/70">
            合并结果与当前权威一致，无需写入。
          </div>
          <div v-if="mergePreview?.status === 'would_merge'" class="flex flex-col gap-1 rounded bg-base-200 p-2">
            <div class="text-xs">
              预演：将修改字段
              <span v-if="mergePreview.applied_fields.length > 0">{{ fieldList(mergePreview.applied_fields) }}</span>
              <span v-else>无</span>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <button type="button" class="btn btn-primary btn-xs" :disabled="mergeBusy || !mergePreviewReady" @click="commitMerge">
                正式合并
              </button>
              <span v-if="!mergePreviewReady" class="text-xs text-warning">选择或补丁在预演后有变化，请重新预演</span>
            </div>
          </div>
        </div>
      </div>
    </div>

    <div v-if="!editing && outcome?.ok" class="text-xs text-base-content/70">
      上次提交：{{ label(UPDATE_STATUS_LABELS, outcome.status) }}
      <span v-if="outcome.changed_fields.length > 0">（{{ fieldList(outcome.changed_fields) }}）</span>
    </div>
  </div>
</template>
