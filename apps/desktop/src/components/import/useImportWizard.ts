/** State and side effects for the guided desktop import flow. */

import { computed, onActivated, onBeforeUnmount, onDeactivated, reactive, ref, watch } from "vue";

import { api } from "../../core/api.ts";
import {
  importUploadAbort,
  importUploadCancel,
  importUploadPrepare,
  subscribeImportUploadProgress,
  type ImportUploadProgress,
} from "../../core/desktop.ts";
import { defaultFrameStructureForm, formFromSpec } from "../../core/frameStructure.ts";
import { buildPreviewOptions } from "../../core/import.ts";
import { makeError, newIdempotencyKey, normalizeError } from "../../core/transport.ts";
import type {
  ApiError,
  DetectFrameStructureCandidate,
  ImportDraftItem,
  ImportPlanItemResult,
  ImportPlanParams,
  ImportPlanResult,
  ImportUploadResult,
  JobView,
  PreviewBackground,
} from "../../core/types.ts";
import {
  buildWizardManifestItem,
  createWizardItem,
  DEFAULT_PREVIEW_COLUMNS,
  DETECT_CONCURRENCY,
  isTerminalJobStatus,
  JOB_POLL_MS,
  requiresFreshUpload,
  runWithConcurrency,
  type ImportWizardItem,
} from "./importWizard.ts";

export function useImportWizard() {
  const step = ref(0);
  const items = ref<ImportWizardItem[]>([]);
  const selectedIndex = ref(0);

  const uploadId = ref<string | null>(null);
  const uploadExpiresAt = ref<string | null>(null);
  const uploading = ref(false);
  const uploadProgress = ref<ImportUploadProgress | null>(null);
  const uploadError = ref<ApiError | null>(null);
  const uploadCommitted = ref(false);
  const commitAttempted = ref(false);

  const background = ref<PreviewBackground>("checkerboard");
  const columnsText = ref(DEFAULT_PREVIEW_COLUMNS);

  const planResult = ref<ImportPlanResult | null>(null);
  const planLoading = ref(false);
  const planError = ref<ApiError | null>(null);
  const planStale = ref(false);

  const committing = ref(false);
  const commitError = ref<ApiError | null>(null);

  const jobId = ref<string | null>(null);
  const job = ref<JobView | null>(null);
  const jobError = ref<ApiError | null>(null);
  const jobLoading = ref(false);

  let uploadGeneration = 0;
  let uploadRequestGeneration = 0;
  let detectionToken = 0;
  let planGeneration = 0;
  let jobGeneration = 0;
  let viewActive = true;
  let autoPlanTimer: ReturnType<typeof setTimeout> | null = null;
  let jobTimer: ReturnType<typeof setTimeout> | null = null;

  function planSucceeded(result: ImportPlanResult): boolean {
    return (
      result.failure_count === 0 &&
      result.success_count === items.value.length &&
      result.items.length === items.value.length &&
      result.items.every((entry) => entry.ok)
    );
  }

  function planItemFor(index: number): ImportPlanItemResult | null {
    const result = planResult.value;
    if (!result) return null;
    return result.items.find((entry) => entry.index === index) ?? result.items[index] ?? null;
  }

  const selectedItem = computed<ImportWizardItem | null>(
    () => items.value[selectedIndex.value] ?? null,
  );
  const selectedPlanItem = computed<ImportPlanItemResult | null>(() =>
    planItemFor(selectedIndex.value),
  );
  const selectedDraft = computed<ImportDraftItem | null>(() => {
    const entry = selectedPlanItem.value;
    return entry?.ok ? entry.draft ?? null : null;
  });

  const builtItems = computed(() =>
    items.value.map((item) => buildWizardManifestItem(item)),
  );
  const itemIssues = computed(() => builtItems.value.map((entry) => entry.issues));
  const hasLocalIssues = computed(() => itemIssues.value.some((list) => list.length > 0));
  const selectedItemIssues = computed(() => itemIssues.value[selectedIndex.value] ?? []);

  const detectingCount = computed(() => items.value.filter((item) => item.detecting).length);
  const allDetected = computed(
    () => items.value.length > 0 && items.value.every((item) => !item.detecting),
  );
  const manifestFingerprint = computed(() =>
    JSON.stringify(builtItems.value.map((entry) => entry.manifestItem)),
  );
  const previewOptions = computed(() => buildPreviewOptions(background.value, columnsText.value));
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
      planError.value === null &&
      !(planResult.value !== null && !planReady.value),
  );

  const planNeedsRestart = computed(
    () => planError.value !== null && requiresFreshUpload(planError.value),
  );
  const commitNeedsRestart = computed(
    () => commitError.value !== null && requiresFreshUpload(commitError.value),
  );

  // --- detection -------------------------------------------------------------

  async function detectItem(
    target: ImportWizardItem,
    generation: number,
    id: string,
  ): Promise<void> {
    const token = ++detectionToken;
    target.detectGeneration = token;
    target.detecting = true;
    target.detectError = null;
    try {
      const outcome = await api.detectFrameStructure({
        upload_id: id,
        source: target.uploadFile.path,
      });
      if (
        uploadGeneration !== generation ||
        uploadId.value !== id ||
        target.detectGeneration !== token
      ) {
        return;
      }
      target.candidates = outcome.candidates;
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
        uploadId.value !== id ||
        target.detectGeneration !== token
      ) {
        return;
      }
      target.candidates = [];
      target.selectedCandidateId = "";
      target.frameForm = defaultFrameStructureForm();
      target.detectError = normalizeError(caught);
    } finally {
      if (
        uploadGeneration === generation &&
        uploadId.value === id &&
        target.detectGeneration === token
      ) {
        target.detecting = false;
      }
    }
  }

  async function runInitialDetection(generation: number, id: string): Promise<void> {
    const snapshot = items.value.slice();
    const tasks = snapshot.map((item) => () => detectItem(item, generation, id));
    await runWithConcurrency(tasks, DETECT_CONCURRENCY);
  }

  function retryDetect(item: ImportWizardItem): void {
    const id = uploadId.value;
    if (!id || uploading.value) return;
    void detectItem(item, uploadGeneration, id);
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

  function acceptUploadResult(result: ImportUploadResult): void {
    uploadGeneration += 1;
    const generation = uploadGeneration;
    clearAutoPlanTimer();
    clearPlanState();
    stopJobTimer();
    jobGeneration += 1;
    uploadId.value = result.upload_id;
    uploadExpiresAt.value = result.expires_at ?? null;
    uploadCommitted.value = false;
    commitAttempted.value = false;
    committing.value = false;
    commitError.value = null;
    jobId.value = null;
    job.value = null;
    jobError.value = null;
    jobLoading.value = false;
    items.value = result.files.map((file) => createWizardItem(file));
    selectedIndex.value = 0;
    step.value = 1;
    void runInitialDetection(generation, result.upload_id);
  }

  async function uploadSelection(paths: readonly string[]): Promise<void> {
    if (uploading.value || paths.length === 0) return;
    const generation = ++uploadRequestGeneration;
    uploading.value = true;
    uploadError.value = null;
    uploadProgress.value = null;
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await subscribeImportUploadProgress((progress) => {
        if (generation === uploadRequestGeneration) uploadProgress.value = progress;
      });
      const result = await importUploadPrepare({ paths: [...paths] });
      if (generation !== uploadRequestGeneration) {
        // Reset happened while preparing; discard the created session politely.
        void importUploadCancel(result.upload_id).catch(() => undefined);
        return;
      }
      if (result.files.length === 0) {
        void importUploadCancel(result.upload_id).catch(() => undefined);
        uploadError.value = makeError("invalid_request", "没有找到可导入的 PNG 文件。", {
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
    planGeneration += 1;
    planLoading.value = false;
    planResult.value = null;
    planError.value = null;
    planStale.value = false;
  }

  async function runPlan(): Promise<ImportPlanResult | null> {
    const id = uploadId.value;
    if (!id || items.value.length === 0 || hasLocalIssues.value) return null;
    clearAutoPlanTimer();
    const current = ++planGeneration;
    planLoading.value = true;
    planError.value = null;
    const params: ImportPlanParams = {
      upload_id: id,
      manifest: { items: builtItems.value.map((entry) => entry.manifestItem) },
      preview_options: previewOptions.value,
    };
    try {
      const outcome = await api.assetsImportPlan(
        params,
        newIdempotencyKey("assets.import.plan"),
      );
      if (current !== planGeneration || uploadId.value !== id) return null;
      planResult.value = outcome;
      planStale.value = false;
      planError.value = null;
      return outcome;
    } catch (caught) {
      if (current !== planGeneration || uploadId.value !== id) return null;
      planResult.value = null;
      planStale.value = false;
      planError.value = normalizeError(caught);
      return null;
    } finally {
      if (current === planGeneration) planLoading.value = false;
    }
  }

  function scheduleAutoPlan(delayMs = 350): void {
    clearAutoPlanTimer();
    if (step.value !== 1) return;
    autoPlanTimer = setTimeout(() => {
      autoPlanTimer = null;
      if (step.value !== 1) return;
      if (items.value.length === 0 || !allDetected.value || hasLocalIssues.value) return;
      if (planLoading.value) return;
      void runPlan();
    }, delayMs);
  }

  async function goToMetadata(): Promise<void> {
    if (!canGoToMetadata.value) return;
    let result = planResult.value;
    if (!result || planStale.value || !planSucceeded(result)) {
      result = await runPlan();
    }
    if (!result || !planSucceeded(result)) return;
    if (hasLocalIssues.value || detectingCount.value > 0 || planLoading.value) return;
    if (step.value !== 1 || uploadId.value === null) return;
    step.value = 2;
  }

  function backToPreview(): void {
    if (committing.value || step.value !== 2) return;
    step.value = 1;
  }

  // --- commit and job polling ------------------------------------------------

  async function confirmImport(): Promise<void> {
    if (committing.value || uploading.value) return;
    const id = uploadId.value;
    if (!id || items.value.length === 0 || hasLocalIssues.value) return;
    committing.value = true;
    commitError.value = null;
    clearAutoPlanTimer();
    const generation = ++planGeneration;
    planLoading.value = true;
    planError.value = null;
    try {
      const outcome = await api.assetsImportPlan(
        {
          upload_id: id,
          manifest: { items: builtItems.value.map((entry) => entry.manifestItem) },
          preview_options: previewOptions.value,
        },
        newIdempotencyKey("assets.import.plan"),
      );
      if (generation !== planGeneration || uploadId.value !== id) return;
      planLoading.value = false;
      planResult.value = outcome;
      planStale.value = false;
      if (!planSucceeded(outcome)) {
        const firstError = outcome.items.find((entry) => !entry.ok && entry.error)?.error;
        commitError.value =
          firstError ??
          makeError("invalid_request", "预演未通过，请检查素材信息后重试。", {
            reason: "invalid_value",
          });
        return;
      }
      commitAttempted.value = true;
      const commit = await api.assetsImportCommit(
        { draft_id: outcome.draft_id },
        newIdempotencyKey("assets.import.commit"),
      );
      if (generation !== planGeneration || uploadId.value !== id) return;
      uploadCommitted.value = true;
      jobId.value = commit.job_id;
      job.value = null;
      jobError.value = null;
      jobLoading.value = false;
      step.value = 3;
      void startJob(commit.job_id);
    } catch (caught) {
      if (generation !== planGeneration || uploadId.value !== id) return;
      commitError.value = normalizeError(caught);
    } finally {
      if (generation === planGeneration) planLoading.value = false;
      if (uploadId.value === id) committing.value = false;
    }
  }

  function stopJobTimer(): void {
    if (jobTimer !== null) {
      clearTimeout(jobTimer);
      jobTimer = null;
    }
  }

  async function loadJob(id: string, generation: number): Promise<void> {
    jobLoading.value = true;
    try {
      const result = await api.jobsGet(id);
      if (jobId.value === id && generation === jobGeneration) {
        job.value = result;
        jobError.value = null;
      }
    } catch (caught) {
      if (jobId.value === id && generation === jobGeneration) {
        jobError.value = normalizeError(caught);
      }
    } finally {
      if (jobId.value === id && generation === jobGeneration) {
        jobLoading.value = false;
      }
    }
  }

  async function pollJob(id: string, generation: number): Promise<void> {
    stopJobTimer();
    if (jobId.value !== id || generation !== jobGeneration) return;
    await loadJob(id, generation);
    if (jobId.value !== id || generation !== jobGeneration) return;
    if (job.value && isTerminalJobStatus(job.value.status)) return;
    if (jobError.value || !viewActive) return;
    jobTimer = setTimeout(() => {
      void pollJob(id, generation);
    }, JOB_POLL_MS);
  }

  async function startJob(id: string): Promise<void> {
    const generation = ++jobGeneration;
    jobId.value = id;
    job.value = null;
    jobError.value = null;
    jobLoading.value = false;
    await pollJob(id, generation);
  }

  function refreshCurrentJob(): void {
    const id = jobId.value;
    if (!id) return;
    const generation = ++jobGeneration;
    void pollJob(id, generation);
  }

  // --- reset / lifecycle -----------------------------------------------------

  function cancelUploadBestEffort(id: string): void {
    void importUploadCancel(id).catch(() => undefined);
  }

  function resetWizard(options: { cancelUpload?: boolean } = {}): void {
    const id = uploadId.value;
    const shouldCancel =
      options.cancelUpload !== false &&
      id !== null &&
      !uploadCommitted.value &&
      !commitAttempted.value &&
      !committing.value;
    const uploadingNow = uploading.value;
    uploadGeneration += 1;
    uploadRequestGeneration += 1;
    planGeneration += 1;
    jobGeneration += 1;
    clearAutoPlanTimer();
    stopJobTimer();
    if (uploadingNow) void importUploadAbort().catch(() => undefined);
    if (shouldCancel && id) cancelUploadBestEffort(id);
    step.value = 0;
    items.value = [];
    selectedIndex.value = 0;
    uploadId.value = null;
    uploadExpiresAt.value = null;
    uploading.value = false;
    uploadProgress.value = null;
    uploadError.value = null;
    uploadCommitted.value = false;
    commitAttempted.value = false;
    background.value = "checkerboard";
    columnsText.value = DEFAULT_PREVIEW_COLUMNS;
    planResult.value = null;
    planError.value = null;
    planStale.value = false;
    planLoading.value = false;
    committing.value = false;
    commitError.value = null;
    jobId.value = null;
    job.value = null;
    jobError.value = null;
    jobLoading.value = false;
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
    if (planLoading.value) {
      planGeneration += 1;
      planLoading.value = false;
    }
    if (planResult.value) planStale.value = true;
    if (step.value === 1) scheduleAutoPlan();
  });

  watch([background, columnsText], () => {
    if (committing.value) return;
    if (planLoading.value) {
      planGeneration += 1;
      planLoading.value = false;
    }
    if (planResult.value) planStale.value = true;
    if (step.value === 1) scheduleAutoPlan(120);
  });

  watch(
    () => [step.value, allDetected.value, hasLocalIssues.value, items.value.length] as const,
    () => {
      if (step.value !== 1) return;
      if (items.value.length === 0 || !allDetected.value || hasLocalIssues.value) return;
      if (!planResult.value || planStale.value || planError.value) scheduleAutoPlan(150);
    },
  );

  onActivated(() => {
    viewActive = true;
    if (jobId.value && (job.value === null || !isTerminalJobStatus(job.value.status))) {
      const generation = ++jobGeneration;
      void pollJob(jobId.value, generation);
    }
  });

  onDeactivated(() => {
    viewActive = false;
    stopJobTimer();
    jobLoading.value = false;
    if (
      uploading.value ||
      (uploadId.value !== null &&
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
    planGeneration += 1;
    jobGeneration += 1;
    const id = uploadId.value;
    if (id && !uploadCommitted.value && !commitAttempted.value && !committing.value) {
      cancelUploadBestEffort(id);
    }
    uploadId.value = null;
  });

  return reactive({
    step,
    items,
    selectedIndex,
    selectedItem,
    selectedPlanItem,
    selectedDraft,
    uploadId,
    uploadExpiresAt,
    uploading,
    uploadProgress,
    uploadError,
    uploadCommitted,
    background,
    columnsText,
    planResult,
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
    jobId,
    job,
    jobError,
    jobLoading,
    planItemFor,
    uploadSelection,
    selectItem,
    retryDetect,
    applyCandidate,
    useSingle,
    runPlan,
    goToMetadata,
    backToPreview,
    confirmImport,
    refreshCurrentJob,
    resetWizard,
    continueImport,
  });
}

export type ImportWizard = ReturnType<typeof useImportWizard>;
