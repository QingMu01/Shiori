/** State and side effects for the guided desktop import flow. */

import { computed, onActivated, onBeforeUnmount, onDeactivated, reactive, ref, watch } from "vue";

import { api } from "../../core/api.ts";
import {
  importUploadAbort,
  importUploadCancel,
  importUploadPrepare,
  subscribeImportUploadProgress,
  type ImportUploadProgress,
} from "../../core/shell/desktop.ts";
import { shortId } from "../../core/format.ts";
import { defaultFrameStructureForm, formFromSpec } from "../../core/assets/frameStructure.ts";
import { groupUploadAssets } from "../../core/import/importSources.ts";
import { buildPreviewOptions } from "../../core/import/import.ts";
import { getActiveLibraryId, makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import { resolveImportTargetLibrary, uploadProgressMatchesLibrary } from "../../core/workspace.ts";
import { connection, libraryDisplayName } from "../../stores/connection.ts";
import { registerLibrarySwitchGuard } from "../../stores/librarySwitchGuard.ts";
import { notify } from "../../stores/notice.ts";
import { workspace } from "../../stores/workspace.ts";
import type {
  ApiError,
  DetectFrameStructureCandidate,
  ImportDraftItem,
  ImportPlanItemResult,
  ImportPlanResult,
  ImportUploadBatch,
  ImportUploadResult,
  JobView,
  PreviewBackground,
} from "../../core/types/index.ts";
import {
  buildWizardManifestItem,
  createWizardItem,
  itemUsesFrameStructure,
  DEFAULT_PREVIEW_COLUMNS,
  DETECT_CONCURRENCY,
  isTerminalJobStatus,
  JOB_POLL_MS,
  requiresFreshUpload,
  runWithConcurrency,
  type ImportWizardItem,
} from "./importWizard.ts";

const PLAN_CONCURRENCY = 2;

interface BatchPlanState {
  batchIndex: number;
  uploadId: string;
  fingerprint: string;
  result: ImportPlanResult;
}

interface ItemPlanEntry {
  key: string;
  uploadId: string;
  fingerprint: string;
  previewKey: string;
  withPreviews: boolean;
  draftId: string;
  expiresAt: string;
  item: ImportPlanItemResult | null;
  loading: boolean;
  error: ApiError | null;
}

export interface ImportJobState {
  batchIndex: number;
  jobId: string;
  job: JobView | null;
  error: ApiError | null;
  loading: boolean;
}

export function useImportWizard() {
  const step = ref(0);
  const items = ref<ImportWizardItem[]>([]);
  const batches = ref<ImportUploadBatch[]>([]);
  const selectedIndex = ref(0);

  const uploading = ref(false);
  const uploadProgress = ref<ImportUploadProgress | null>(null);
  const uploadError = ref<ApiError | null>(null);
  const uploadCommitted = ref(false);
  const commitAttempted = ref(false);

  const background = ref<PreviewBackground>("checkerboard");
  const columnsText = ref(DEFAULT_PREVIEW_COLUMNS);

  const batchPlans = ref<BatchPlanState[]>([]);
  const itemPlans = ref<Record<string, ItemPlanEntry>>({});
  const ensureLoading = ref(false);
  const ensurePlanError = ref<ApiError | null>(null);

  const committing = ref(false);
  const commitError = ref<ApiError | null>(null);

  const jobs = ref<ImportJobState[]>([]);
  const commitKeys = new Map<number, string>();

  let wizardLibraryId: string | null = null;
  let unregisterGuard: (() => void) | null = null;
  const targetLibraryId = ref<string | null>(null);
  let uploadGeneration = 0;
  let uploadRequestGeneration = 0;
  let detectionToken = 0;
  let jobGeneration = 0;
  let viewActive = true;
  let autoPlanTimer: ReturnType<typeof setTimeout> | null = null;
  let jobTimer: ReturnType<typeof setTimeout> | null = null;
  const planRequests = new Map<string, Promise<ImportPlanItemResult | null>>();
  const planTokens = new Map<string, number>();

  const targetLibraryLabel = computed(() => {
    const id = targetLibraryId.value;
    if (!id) return "";
    const library = workspace.libraries.find((item) => item.library_id === id);
    if (library) {
      const name = library.name?.trim();
      return name ? `${name}（${library.alias}）` : library.alias;
    }
    return libraryDisplayName.value || id.slice(0, 8);
  });

  function resolveUploadTarget(): string | null {
    const hasActiveWizard = uploading.value || committing.value || step.value !== 0 || batches.value.length > 0;
    const resolved = resolveImportTargetLibrary({
      wizardLibraryId: hasActiveWizard ? wizardLibraryId : null,
      activeLibraryId: getActiveLibraryId(),
    });
    if (resolved.error || !resolved.libraryId) {
      uploadError.value = makeError("invalid_request", "未选择目标素材库，无法开始导入。", {
        field: "library_id",
        reason: resolved.error ?? "missing_target_library",
      });
      return null;
    }
    wizardLibraryId = resolved.libraryId;
    targetLibraryId.value = resolved.libraryId;
    return resolved.libraryId;
  }

  function clearUploadTarget(): void {
    wizardLibraryId = null;
    targetLibraryId.value = null;
  }

  const uploadExpiresAt = computed<string | null>(() => {
    const times = batches.value
      .map((batch) => batch.expires_at)
      .filter((value): value is string => typeof value === "string" && value.length > 0)
      .sort();
    return times[0] ?? null;
  });
  const batchCount = computed(() => batches.value.length);

  function uploadIdForItem(item: ImportWizardItem): string | null {
    return batches.value[item.batchIndex]?.upload_id ?? null;
  }

  function planKeyFor(item: ImportWizardItem): string {
    return `${uploadIdForItem(item) ?? ""}\u0000${item.uploadFile.path}`;
  }

  function blankItemPlanEntry(key: string, uploadId: string): ItemPlanEntry {
    return {
      key,
      uploadId,
      fingerprint: "",
      previewKey: "",
      withPreviews: false,
      draftId: "",
      expiresAt: "",
      item: null,
      loading: false,
      error: null,
    };
  }

  function setItemPlanEntry(
    key: string,
    uploadId: string,
    patch: Partial<ItemPlanEntry>,
  ): void {
    const current = itemPlans.value[key] ?? blankItemPlanEntry(key, uploadId);
    itemPlans.value = {
      ...itemPlans.value,
      [key]: { ...current, ...patch, key, uploadId },
    };
  }

  function deleteItemPlanEntry(key: string): void {
    if (!(key in itemPlans.value)) return;
    const next = { ...itemPlans.value };
    delete next[key];
    itemPlans.value = next;
  }

  function itemForBatchLocal(batchIndex: number, localIndex: number): ImportWizardItem | null {
    const inBatch = items.value.filter((item) => item.batchIndex === batchIndex);
    return inBatch[localIndex] ?? null;
  }

  const builtItems = computed(() =>
    items.value.map((item) => buildWizardManifestItem(item)),
  );
  const itemFingerprints = computed(() =>
    builtItems.value.map((entry) => JSON.stringify(entry.manifestItem)),
  );
  const itemIssues = computed(() => builtItems.value.map((entry) => entry.issues));
  const hasLocalIssues = computed(() => itemIssues.value.some((list) => list.length > 0));

  const selectedItem = computed<ImportWizardItem | null>(
    () => items.value[selectedIndex.value] ?? null,
  );
  const selectedItemIssues = computed(() => itemIssues.value[selectedIndex.value] ?? []);
  const selectedItemFingerprint = computed(
    () => itemFingerprints.value[selectedIndex.value] ?? "",
  );
  const selectedEntry = computed<ItemPlanEntry | null>(() => {
    const item = selectedItem.value;
    if (!item) return null;
    return itemPlans.value[planKeyFor(item)] ?? null;
  });

  const detectingCount = computed(() => items.value.filter((item) => item.detecting).length);
  const allDetected = computed(
    () => items.value.length > 0 && items.value.every((item) => !item.detecting),
  );
  const manifestFingerprint = computed(() =>
    JSON.stringify(builtItems.value.map((entry) => entry.manifestItem)),
  );
  const previewOptions = computed(() => buildPreviewOptions(background.value, columnsText.value));
  const previewOptionsKey = computed(() => JSON.stringify(previewOptions.value));

  function planItemFor(index: number): ImportPlanItemResult | null {
    const item = items.value[index];
    if (!item) return null;
    const entry = itemPlans.value[planKeyFor(item)];
    if (!entry?.item) return null;
    return { ...entry.item, index };
  }

  const selectedPlanItem = computed<ImportPlanItemResult | null>(() =>
    planItemFor(selectedIndex.value),
  );
  const selectedDraft = computed<ImportDraftItem | null>(() => {
    const entry = selectedPlanItem.value;
    return entry?.ok ? entry.draft ?? null : null;
  });

  const planLoading = computed(
    () =>
      ensureLoading.value ||
      items.value.some((item) => itemPlans.value[planKeyFor(item)]?.loading === true),
  );
  const planError = computed<ApiError | null>(
    () => selectedEntry.value?.error ?? ensurePlanError.value,
  );
  const planStale = computed(() => {
    const entry = selectedEntry.value;
    if (!entry?.item) return false;
    const fingerprint = selectedItemFingerprint.value;
    if (entry.fingerprint !== fingerprint) return true;
    if (!entry.withPreviews) return true;
    return entry.previewKey !== previewOptionsKey.value;
  });

  const planResult = computed<ImportPlanResult | null>(() => {
    if (items.value.length === 0 || batches.value.length === 0) return null;
    const plannedItems: ImportPlanItemResult[] = [];
    let expiresAt = "";
    let draftId = "";
    for (let index = 0; index < items.value.length; index += 1) {
      const item = items.value[index];
      const entry = itemPlans.value[planKeyFor(item)];
      if (!entry || !entry.item || entry.loading || entry.error !== null) return null;
      if (entry.fingerprint !== (itemFingerprints.value[index] ?? "")) return null;
      plannedItems.push({ ...entry.item, index });
      if (entry.expiresAt && (!expiresAt || entry.expiresAt < expiresAt)) {
        expiresAt = entry.expiresAt;
      }
      if (!draftId) draftId = entry.draftId;
    }
    const successCount = plannedItems.filter((entry) => entry.ok).length;
    const failureCount = plannedItems.length - successCount;
    return {
      draft_id: draftId,
      expires_at: expiresAt,
      items: plannedItems,
      success_count: successCount,
      failure_count: failureCount,
      status: failureCount === 0 ? "succeeded" : successCount > 0 ? "partial" : "failed",
    };
  });

  const planDraftLabel = computed(() => {
    const entry = selectedEntry.value;
    if (entry?.draftId) return shortId(entry.draftId);
    const count = items.value.filter(
      (item) => (itemPlans.value[planKeyFor(item)]?.draftId ?? "") !== "",
    ).length;
    return count > 0 ? `${count} 个条目草稿` : "";
  });

  function planSucceeded(result: ImportPlanResult): boolean {
    return (
      result.failure_count === 0 &&
      result.success_count === items.value.length &&
      result.items.length === items.value.length &&
      result.items.every((entry) => entry.ok)
    );
  }

  const planReady = computed(() => {
    const result = planResult.value;
    return result !== null && planSucceeded(result);
  });

  const canGoToMetadata = computed(
    () =>
      step.value === 1 &&
      items.value.length > 0 &&
      !hasLocalIssues.value &&
      detectingCount.value === 0 &&
      !planLoading.value &&
      !ensureLoading.value &&
      !committing.value &&
      planError.value === null &&
      !(planResult.value !== null && !planReady.value),
  );

  const planNeedsRestart = computed(
    () => planError.value !== null && requiresFreshUpload(planError.value),
  );
  const commitNeedsRestart = computed(
    () => commitError.value !== null && requiresFreshUpload(commitError.value),
  );
  const jobLoading = computed(() => jobs.value.some((state) => state.loading));

  // --- detection -------------------------------------------------------------

  async function detectItem(target: ImportWizardItem, generation: number): Promise<void> {
    if (!itemUsesFrameStructure(target)) {
      target.detecting = false;
      return;
    }
    const token = ++detectionToken;
    target.detectGeneration = token;
    target.detecting = true;
    target.detectError = null;
    const id = uploadIdForItem(target);
    if (!id) {
      target.detecting = false;
      return;
    }
    try {
      const outcome = await api.detectFrameStructure(
        {
          upload_id: id,
          source: target.uploadFile.path,
        },
        wizardLibraryId ?? undefined,
      );
      if (
        uploadGeneration !== generation ||
        uploadIdForItem(target) !== id ||
        target.detectGeneration !== token
      ) {
        return;
      }
      target.candidates = outcome.candidates;
      target.sourceWidth = outcome.source_width;
      target.sourceHeight = outcome.source_height;
      const first = outcome.candidates[0];
      if (first) {
        target.selectedCandidateId = first.candidate_id;
        target.frameForm = formFromSpec(first.frame_structure);
      } else {
        target.selectedCandidateId = "";
        target.frameForm = defaultFrameStructureForm();
      }
    } catch (caught) {
      if (
        uploadGeneration !== generation ||
        uploadIdForItem(target) !== id ||
        target.detectGeneration !== token
      ) {
        return;
      }
      target.candidates = [];
      target.selectedCandidateId = "";
      target.frameForm = defaultFrameStructureForm();
      const error = normalizeError(caught);
      const sourceWidth = Number(error.details.source_width);
      const sourceHeight = Number(error.details.source_height);
      target.sourceWidth =
        Number.isSafeInteger(sourceWidth) && sourceWidth > 0 ? sourceWidth : null;
      target.sourceHeight =
        Number.isSafeInteger(sourceHeight) && sourceHeight > 0 ? sourceHeight : null;
      target.detectError = error;
    } finally {
      if (
        uploadGeneration === generation &&
        uploadIdForItem(target) === id &&
        target.detectGeneration === token
      ) {
        target.detecting = false;
        const selected = selectedItem.value;
        if (
          step.value === 1 &&
          selected &&
          planKeyFor(selected) === planKeyFor(target)
        ) {
          scheduleSelectedPlan(120);
        }
      }
    }
  }

  async function runInitialDetection(generation: number): Promise<void> {
    const snapshot = items.value.slice();
    const tasks = snapshot.map((item) => () => detectItem(item, generation));
    await runWithConcurrency(tasks, DETECT_CONCURRENCY);
  }

  function retryDetect(item: ImportWizardItem): void {
    if (uploading.value || !uploadIdForItem(item)) return;
    void detectItem(item, uploadGeneration);
  }

  function applyCandidate(item: ImportWizardItem, candidate: DetectFrameStructureCandidate): void {
    item.selectedCandidateId = candidate.candidate_id;
    item.frameForm = formFromSpec(candidate.frame_structure);
    item.detectError = null;
  }

  function useSingle(item: ImportWizardItem): void {
    item.selectedCandidateId = "";
    item.frameForm = defaultFrameStructureForm();
  }

  function selectItem(index: number): void {
    if (index >= 0 && index < items.value.length) selectedIndex.value = index;
  }

  // --- upload ----------------------------------------------------------------

  function cancelUploadBestEffort(id: string): void {
    void importUploadCancel(id, wizardLibraryId).catch(() => undefined);
  }

  function acceptUploadResult(result: ImportUploadResult): void {
    uploadGeneration += 1;
    const generation = uploadGeneration;
    clearAutoPlanTimer();
    stopJobTimer();
    jobGeneration += 1;
    clearPlanState();
    batches.value = result.batches;
    items.value = groupUploadAssets(result.batches).map(({ primary, extraFiles, batchIndex }) =>
      createWizardItem(primary, batchIndex, extraFiles),
    );
    jobs.value = [];
    commitKeys.clear();
    selectedIndex.value = 0;
    uploadCommitted.value = false;
    commitAttempted.value = false;
    committing.value = false;
    commitError.value = null;
    step.value = 1;
    void runInitialDetection(generation);
  }

  async function uploadSelection(paths: readonly string[]): Promise<void> {
    if (uploading.value || paths.length === 0) return;
    const target = resolveUploadTarget();
    if (!target) return;
    const generation = ++uploadRequestGeneration;
    uploading.value = true;
    uploadError.value = null;
    uploadProgress.value = null;
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await subscribeImportUploadProgress((progress) => {
        if (generation !== uploadRequestGeneration) return;
        if (!uploadProgressMatchesLibrary(progress.libraryId, target)) return;
        uploadProgress.value = progress;
      });
      const result = await importUploadPrepare({ paths: [...paths], libraryId: target });
      if (generation !== uploadRequestGeneration) {
        // Reset happened while preparing; discard the created sessions politely.
        for (const batch of result.batches) cancelUploadBestEffort(batch.upload_id);
        return;
      }
      if (result.batches.every((batch) => batch.files.length === 0)) {
        for (const batch of result.batches) cancelUploadBestEffort(batch.upload_id);
        uploadError.value = makeError("invalid_request", "没有找到可导入的素材文件。", {
          field: "paths",
          reason: "missing_field",
        });
        return;
      }
      acceptUploadResult(result);
      uploadProgress.value = null;
    } catch (caught) {
      if (generation !== uploadRequestGeneration) return;
      uploadError.value = normalizeError(caught);
    } finally {
      if (unlisten) unlisten();
      if (generation === uploadRequestGeneration) uploading.value = false;
    }
  }

  // --- draft plan ------------------------------------------------------------

  function clearAutoPlanTimer(): void {
    if (autoPlanTimer !== null) {
      clearTimeout(autoPlanTimer);
      autoPlanTimer = null;
    }
  }

  function clearPlanState(): void {
    itemPlans.value = {};
    batchPlans.value = [];
    ensurePlanError.value = null;
    ensureLoading.value = false;
  }

  function planOne(
    index: number,
    options: { previews: boolean; force?: boolean },
  ): Promise<ImportPlanItemResult | null> {
    const item = items.value[index];
    if (!item || item.detecting) return Promise.resolve(null);
    if ((itemIssues.value[index]?.length ?? 0) > 0) return Promise.resolve(null);
    const uploadId = uploadIdForItem(item);
    const built = builtItems.value[index];
    if (!uploadId || !built) return Promise.resolve(null);
    const key = planKeyFor(item);
    const fingerprint = itemFingerprints.value[index] ?? "";
    const previewKey = previewOptionsKey.value;
    const existing = itemPlans.value[key];
    if (
      !options.force &&
      existing &&
      existing.fingerprint === fingerprint &&
      !existing.loading &&
      existing.error === null &&
      existing.item !== null &&
      (!options.previews ||
        (existing.withPreviews && existing.previewKey === previewKey))
    ) {
      return Promise.resolve(existing.item);
    }
    const requestKey = `${key}\u0000${fingerprint}\u0000${options.previews ? previewKey : "no-preview"}`;
    const inflight = planRequests.get(requestKey);
    if (inflight) return inflight;
    const generation = uploadGeneration;
    const token = (planTokens.get(key) ?? 0) + 1;
    planTokens.set(key, token);
    ensurePlanError.value = null;
    setItemPlanEntry(key, uploadId, { loading: true, error: null });
    const request = (async (): Promise<ImportPlanItemResult | null> => {
      try {
        const requestPreviewOptions = options.previews
          ? previewOptions.value
          : { ...previewOptions.value, render_previews: false };
        const outcome = await api.assetsImportPlan(
          {
            upload_id: uploadId,
            manifest: { items: [built.manifestItem] },
            preview_options: requestPreviewOptions,
          },
          newIdempotencyKey("assets.import.plan"),
          wizardLibraryId ?? undefined,
        );
        if (uploadGeneration !== generation) return null;
        const stillPresent = items.value.some((candidate) => planKeyFor(candidate) === key);
        if (!stillPresent) return null;
        const result = outcome.items[0] ?? null;
        if (planTokens.get(key) === token) {
          setItemPlanEntry(key, uploadId, {
            fingerprint,
            previewKey: options.previews ? previewKey : "",
            withPreviews: options.previews,
            draftId: outcome.draft_id,
            expiresAt: outcome.expires_at,
            item: result,
            loading: false,
            error: null,
          });
        }
        return result;
      } catch (caught) {
        if (uploadGeneration === generation && planTokens.get(key) === token) {
          const stillPresent = items.value.some((candidate) => planKeyFor(candidate) === key);
          if (stillPresent) {
            setItemPlanEntry(key, uploadId, {
              loading: false,
              error: normalizeError(caught),
            });
          }
        }
        return null;
      } finally {
        planRequests.delete(requestKey);
      }
    })();
    planRequests.set(requestKey, request);
    return request;
  }

  async function runPlan(): Promise<ImportPlanResult | null> {
    clearAutoPlanTimer();
    ensurePlanError.value = null;
    const index = selectedIndex.value;
    const item = items.value[index];
    if (!item || item.detecting || batches.value.length === 0) return null;
    await planOne(index, { previews: true });
    return planResult.value;
  }

  function scheduleSelectedPlan(delayMs = 350): void {
    clearAutoPlanTimer();
    if (step.value !== 1) return;
    autoPlanTimer = setTimeout(() => {
      autoPlanTimer = null;
      if (step.value !== 1) return;
      const item = selectedItem.value;
      if (!item || item.detecting) return;
      if ((selectedItemIssues.value.length ?? 0) > 0) return;
      void planOne(selectedIndex.value, { previews: true });
    }, delayMs);
  }

  async function ensureAllPlans(): Promise<ImportPlanResult | null> {
    if (batches.value.length === 0 || items.value.length === 0) return null;
    const generation = uploadGeneration;
    ensureLoading.value = true;
    ensurePlanError.value = null;
    try {
      const tasks = items.value.map((item, index) => () => {
        if (uploadGeneration !== generation) return Promise.resolve(null);
        if (item.detecting) return Promise.resolve(null);
        if ((itemIssues.value[index]?.length ?? 0) > 0) return Promise.resolve(null);
        return planOne(index, { previews: index === selectedIndex.value });
      });
      await runWithConcurrency(tasks, PLAN_CONCURRENCY);
      if (uploadGeneration !== generation) return null;
      const firstError = items.value
        .map((item) => itemPlans.value[planKeyFor(item)]?.error)
        .find((error): error is ApiError => error !== null && error !== undefined);
      if (firstError) ensurePlanError.value = firstError;
      return planResult.value;
    } finally {
      ensureLoading.value = false;
    }
  }

  async function goToMetadata(): Promise<void> {
    if (!canGoToMetadata.value) return;
    const generation = uploadGeneration;
    await ensureAllPlans();
    if (uploadGeneration !== generation) return;
    const result = planResult.value;
    if (!result || !planSucceeded(result)) return;
    if (hasLocalIssues.value || detectingCount.value > 0 || ensureLoading.value) return;
    if (step.value !== 1 || batches.value.length === 0) return;
    step.value = 2;
  }

  function backToPreview(): void {
    if (committing.value || step.value !== 2) return;
    step.value = 1;
  }

  // --- item removal ----------------------------------------------------------

  function removeItemAt(index: number): boolean {
    const item = items.value[index];
    if (!item) return false;
    const batchIndex = item.batchIndex;
    const batch = batches.value[batchIndex];
    if (!batch) return false;
    const planKey = planKeyFor(item);
    const removedPaths = new Set(
      [item.uploadFile, ...item.extraFiles].map((file) => file.path),
    );
    const remaining = batch.files.filter((file) => !removedPaths.has(file.path));
    if (remaining.length === 0) {
      cancelUploadBestEffort(batch.upload_id);
      batches.value.splice(batchIndex, 1);
      for (const other of items.value) {
        if (other.batchIndex > batchIndex) other.batchIndex -= 1;
      }
    } else {
      batch.files = remaining;
    }
    item.detectGeneration += 1;
    deleteItemPlanEntry(planKey);
    items.value.splice(index, 1);
    return true;
  }

  function afterItemRemoval(): void {
    if (items.value.length === 0) {
      resetWizard({ cancelUpload: false });
      return;
    }
    if (selectedIndex.value >= items.value.length) {
      selectedIndex.value = Math.max(0, items.value.length - 1);
    }
    if (step.value === 1) scheduleSelectedPlan(80);
  }

  function removeItem(index: number): void {
    if (committing.value || uploading.value || jobs.value.length > 0) return;
    if (!removeItemAt(index)) return;
    afterItemRemoval();
  }

  function removeFailedItems(): void {
    if (committing.value || uploading.value || jobs.value.length > 0) return;
    const result = planResult.value;
    if (!result || result.failure_count === 0) return;
    const failed = result.items
      .filter((entry) => !entry.ok)
      .map((entry) => entry.index)
      .sort((left, right) => right - left);
    let removed = 0;
    for (const index of failed) {
      if (removeItemAt(index)) removed += 1;
    }
    if (removed > 0) afterItemRemoval();
  }

  // --- commit and job polling ------------------------------------------------

  async function prepareCommitBatchPlans(
    uploadToken: number,
  ): Promise<BatchPlanState[] | null> {
    const committed = new Set(jobs.value.map((state) => state.batchIndex));
    const next: BatchPlanState[] = [];
    for (let batchIndex = 0; batchIndex < batches.value.length; batchIndex += 1) {
      if (uploadGeneration !== uploadToken) return null;
      if (committed.has(batchIndex)) {
        const retained = batchPlans.value.find((plan) => plan.batchIndex === batchIndex);
        if (retained) next.push(retained);
        continue;
      }
      const batch = batches.value[batchIndex];
      const slice = builtItems.value.filter(
        (_entry, index) => items.value[index]?.batchIndex === batchIndex,
      );
      if (slice.length === 0) continue;
      const fingerprint = JSON.stringify(slice.map((entry) => entry.manifestItem));
      const existing = batchPlans.value.find(
        (plan) =>
          plan.batchIndex === batchIndex &&
          plan.uploadId === batch.upload_id &&
          plan.fingerprint === fingerprint,
      );
      if (existing) {
        next.push(existing);
        continue;
      }
      const outcome = await api.assetsImportPlan(
        {
          upload_id: batch.upload_id,
          manifest: { items: slice.map((entry) => entry.manifestItem) },
          preview_options: { ...previewOptions.value, render_previews: false },
        },
        newIdempotencyKey("assets.import.plan"),
        wizardLibraryId ?? undefined,
      );
      if (uploadGeneration !== uploadToken) return null;
      next.push({
        batchIndex,
        uploadId: batch.upload_id,
        fingerprint,
        result: outcome,
      });
    }
    next.sort((left, right) => left.batchIndex - right.batchIndex);
    batchPlans.value = next;
    return next;
  }

  async function confirmImport(): Promise<void> {
    if (committing.value || uploading.value) return;
    if (items.value.length === 0 || hasLocalIssues.value || batches.value.length === 0) return;
    committing.value = true;
    commitError.value = null;
    clearAutoPlanTimer();
    const uploadToken = uploadGeneration;
    try {
      const plans = await prepareCommitBatchPlans(uploadToken);
      if (!plans || uploadGeneration !== uploadToken) return;
      if (plans.length === 0) {
        commitError.value = makeError("invalid_request", "预演未通过，请检查素材信息后重试。", {
          reason: "invalid_value",
        });
        return;
      }
      for (const plan of plans) {
        const failure = plan.result.items.find((entry) => !entry.ok);
        if (!failure) continue;
        commitError.value =
          failure.error ??
          makeError("invalid_request", "预演未通过，请检查素材信息后重试。", {
            reason: "invalid_value",
          });
        return;
      }
      const existing = new Map(jobs.value.map((state) => [state.batchIndex, state]));
      for (const plan of plans) {
        if (existing.has(plan.batchIndex)) continue;
        if (uploadGeneration !== uploadToken) return;
        commitAttempted.value = true;
        let key = commitKeys.get(plan.batchIndex);
        if (!key) {
          key = newIdempotencyKey("assets.import.commit");
          commitKeys.set(plan.batchIndex, key);
        }
        const commit = await api.assetsImportCommit(
          { draft_id: plan.result.draft_id },
          key,
          wizardLibraryId ?? undefined,
        );
        if (uploadGeneration !== uploadToken) return;
        const state: ImportJobState = {
          batchIndex: plan.batchIndex,
          jobId: commit.job_id,
          job: null,
          error: null,
          loading: false,
        };
        existing.set(plan.batchIndex, state);
        jobs.value = [...jobs.value, state].sort(
          (left, right) => left.batchIndex - right.batchIndex,
        );
      }
      if (uploadGeneration !== uploadToken) return;
      uploadCommitted.value = true;
      step.value = 3;
      startJobs();
    } catch (caught) {
      if (uploadGeneration !== uploadToken) return;
      commitError.value = normalizeError(caught);
      if (jobs.value.length > 0) startJobs();
    } finally {
      if (uploadGeneration === uploadToken) committing.value = false;
    }
  }

  function stopJobTimer(): void {
    if (jobTimer !== null) {
      clearTimeout(jobTimer);
      jobTimer = null;
    }
  }

  async function loadJobState(state: ImportJobState, generation: number): Promise<void> {
    if (generation !== jobGeneration) return;
    state.loading = true;
    try {
      const result = await api.jobsGet(state.jobId, wizardLibraryId ?? undefined);
      if (generation === jobGeneration) {
        state.job = result;
        state.error = null;
      }
    } catch (caught) {
      if (generation === jobGeneration) state.error = normalizeError(caught);
    } finally {
      if (generation === jobGeneration) state.loading = false;
    }
  }

  async function pollJobs(generation: number): Promise<void> {
    stopJobTimer();
    if (generation !== jobGeneration) return;
    await Promise.all(jobs.value.map((state) => loadJobState(state, generation)));
    if (generation !== jobGeneration) return;
    const pending = jobs.value.some(
      (state) =>
        !state.error &&
        (state.job === null || !isTerminalJobStatus(state.job.status)),
    );
    if (!pending || !viewActive) return;
    jobTimer = setTimeout(() => {
      void pollJobs(generation);
    }, JOB_POLL_MS);
  }

  function startJobs(): void {
    stopJobTimer();
    if (jobs.value.length === 0) return;
    const generation = ++jobGeneration;
    void pollJobs(generation);
  }

  function refreshCurrentJob(): void {
    if (jobs.value.length === 0) return;
    const generation = ++jobGeneration;
    void pollJobs(generation);
  }

  // --- reset / lifecycle -----------------------------------------------------

  function resetWizard(options: { cancelUpload?: boolean } = {}): void {
    const uploadIds = batches.value.map((batch) => batch.upload_id);
    const uploadLibrary = wizardLibraryId;
    const shouldCancel =
      options.cancelUpload !== false &&
      uploadIds.length > 0 &&
      !uploadCommitted.value &&
      !commitAttempted.value &&
      !committing.value;
    const uploadingNow = uploading.value;
    uploadGeneration += 1;
    uploadRequestGeneration += 1;
    jobGeneration += 1;
    clearAutoPlanTimer();
    stopJobTimer();
    if (uploadingNow) void importUploadAbort(uploadLibrary).catch(() => undefined);
    if (shouldCancel) {
      for (const id of uploadIds) {
        void importUploadCancel(id, uploadLibrary).catch(() => undefined);
      }
    }
    clearUploadTarget();
    step.value = 0;
    batches.value = [];
    items.value = [];
    clearPlanState();
    jobs.value = [];
    commitKeys.clear();
    selectedIndex.value = 0;
    uploading.value = false;
    uploadProgress.value = null;
    uploadError.value = null;
    uploadCommitted.value = false;
    commitAttempted.value = false;
    background.value = "checkerboard";
    columnsText.value = DEFAULT_PREVIEW_COLUMNS;
    committing.value = false;
    commitError.value = null;
  }

  function continueImport(): void {
    resetWizard({ cancelUpload: false });
  }

  watch(manifestFingerprint, () => {
    if (committing.value) return;
    for (const item of items.value) {
      if (!item.selectedCandidateId) continue;
      const candidate = item.candidates.find(
        (entry) => entry.candidate_id === item.selectedCandidateId,
      );
      if (candidate && candidate.frame_structure.mode !== item.frameForm.mode) {
        item.selectedCandidateId = "";
      }
    }
    if (step.value === 1) scheduleSelectedPlan();
  });

  watch([background, columnsText], () => {
    if (committing.value) return;
    if (step.value === 1) scheduleSelectedPlan(120);
  });

  watch(
    () =>
      [
        step.value,
        selectedIndex.value,
        selectedItem.value?.detecting ?? false,
        selectedItemFingerprint.value,
        hasLocalIssues.value,
      ] as const,
    () => {
      if (step.value !== 1) return;
      const item = selectedItem.value;
      if (!item || item.detecting || hasLocalIssues.value) return;
      scheduleSelectedPlan(150);
    },
  );

  onActivated(() => {
    viewActive = true;
    const pending = jobs.value.some(
      (state) =>
        !state.error &&
        (state.job === null || !isTerminalJobStatus(state.job.status)),
    );
    if (pending) startJobs();
  });

  onDeactivated(() => {
    viewActive = false;
    stopJobTimer();
    for (const state of jobs.value) state.loading = false;
    const uploadIds = batches.value.map((batch) => batch.upload_id);
    const hasUnsubmittedBatch = jobs.value.length < batches.value.length;
    if (
      uploading.value ||
      (uploadIds.length > 0 &&
        hasUnsubmittedBatch &&
        !uploadCommitted.value &&
        !commitAttempted.value &&
        !committing.value)
    ) {
      resetWizard({ cancelUpload: true });
    }
  });

  onBeforeUnmount(() => {
    viewActive = false;
    stopJobTimer();
    clearAutoPlanTimer();
    uploadGeneration += 1;
    uploadRequestGeneration += 1;
    jobGeneration += 1;
    const uploadIds = batches.value.map((batch) => batch.upload_id);
    if (
      uploadIds.length > 0 &&
      !uploadCommitted.value &&
      !commitAttempted.value &&
      !committing.value
    ) {
      for (const id of uploadIds) {
        void importUploadCancel(id, wizardLibraryId).catch(() => undefined);
      }
    }
    batches.value = [];
    unregisterGuard?.();
    unregisterGuard = null;
  });

  function connectionActiveLibraryId(): string | null {
    return connection.activeLibraryId;
  }

  unregisterGuard = registerLibrarySwitchGuard({
    reason: () => {
      if (uploading.value || committing.value) return "当前正在上传或提交导入，切换素材库会中断操作。";
      if (step.value !== 0 && batches.value.length > 0 && !uploadCommitted.value) {
        return "当前导入尚未完成，切换素材库会取消上传草稿。";
      }
      return null;
    },
    abort: () => resetWizard({ cancelUpload: true }),
  });

  watch(
    () => connectionActiveLibraryId(),
    (next) => {
      if (!wizardLibraryId || next === wizardLibraryId) return;
      if (
        uploading.value ||
        committing.value ||
        (step.value !== 0 && batches.value.length > 0 && !uploadCommitted.value)
      ) {
        notify({ kind: "warning", title: "已切换素材库，取消未完成的导入" });
        resetWizard({ cancelUpload: true });
      }
    },
  );

  return reactive({
    step,
    items,
    targetLibraryId,
    targetLibraryLabel,
    batches,
    batchCount,
    selectedIndex,
    selectedItem,
    selectedPlanItem,
    selectedDraft,
    uploadExpiresAt,
    uploading,
    uploadProgress,
    uploadError,
    uploadCommitted,
    background,
    columnsText,
    planResult,
    planDraftLabel,
    planLoading,
    planError,
    planStale,
    planReady,
    hasLocalIssues,
    itemIssues,
    selectedItemIssues,
    detectingCount,
    allDetected,
    canGoToMetadata,
    planNeedsRestart,
    committing,
    commitError,
    commitNeedsRestart,
    jobs,
    jobLoading,
    planItemFor,
    itemForBatchLocal,
    uploadSelection,
    selectItem,
    retryDetect,
    applyCandidate,
    useSingle,
    runPlan,
    goToMetadata,
    backToPreview,
    removeItem,
    removeFailedItems,
    confirmImport,
    refreshCurrentJob,
    resetWizard,
    continueImport,
  });
}

export type ImportWizard = ReturnType<typeof useImportWizard>;
