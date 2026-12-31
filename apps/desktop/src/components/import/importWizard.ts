/** Types and pure helpers for the guided desktop import flow. */

import { formatDuration } from "../../core/format.ts";
import {
  buildFrameStructure,
  defaultFrameStructureForm,
  type FrameStructureForm,
} from "../../core/assets/frameStructure.ts";
import {
  buildImportManifestItemForUpload,
  defaultAssetTitle,
  isFrameImageUpload,
  normalizeImportMetadata,
} from "../../core/import/importSources.ts";
import { ADDITIONAL_FILE_ROLES } from "../../core/import/import.ts";
import { FRAME_MODE_LABELS, label } from "../../core/labels.ts";
import { splitTags } from "../../core/assets/metadata.ts";
import { errorReason } from "../../core/transport.ts";
import type {
  ApiError,
  DetectFrameStructureCandidate,
  FrameStructureMode,
  FrameStructureSummary,
  ImportManifestItem,
  ImportMetadata,
  ImportUploadFile,
  PreviewBackground,
} from "../../core/types/index.ts";

export const WIZARD_STEPS: readonly { label: string; hint: string }[] = [
  { label: "选择文件", hint: "拖入或选择素材" },
  { label: "识别与预览", hint: "确认结构与预览" },
  { label: "补充信息", hint: "标题与标签" },
  { label: "导入完成", hint: "查看结果" },
];

export const FRAME_SOURCE_ROLES = ["primary", ...ADDITIONAL_FILE_ROLES] as const;
export const FRAME_MODES: readonly FrameStructureMode[] = ["single", "grid", "explicit", "files"];
export const PREVIEW_BACKGROUNDS: readonly PreviewBackground[] = ["checkerboard", "light", "dark"];
export const DEFAULT_PREVIEW_COLUMNS = "4";
export const JOB_POLL_MS = 1500;
export const DETECT_CONCURRENCY = 4;

export interface ImportWizardItem {
  uploadFile: ImportUploadFile;
  /** Companion files of a multi-file asset package (textures, models, atlas metadata...). */
  extraFiles: ImportUploadFile[];
  /** Index into the wizard's upload batch list. */
  batchIndex: number;
  title: string;
  tagsText: string;
  summary: string;
  description: string;
  category: string;
  series: string;
  notes: string;
  frameForm: FrameStructureForm;
  sourceWidth: number | null;
  sourceHeight: number | null;
  candidates: DetectFrameStructureCandidate[];
  selectedCandidateId: string;
  detecting: boolean;
  detectError: ApiError | null;
  /** Monotonic token so stale detection responses for this item are ignored. */
  detectGeneration: number;
}

export function createWizardItem(
  file: ImportUploadFile,
  batchIndex: number,
  extraFiles: ImportUploadFile[] = [],
): ImportWizardItem {
  const frameImage = isFrameImageUpload(file);
  return {
    uploadFile: file,
    extraFiles,
    batchIndex,
    title: defaultAssetTitle(file.name ?? file.path),
    tagsText: "",
    summary: "",
    description: "",
    category: "",
    series: "",
    notes: "",
    frameForm: defaultFrameStructureForm(),
    sourceWidth: null,
    sourceHeight: null,
    candidates: [],
    selectedCandidateId: "",
    detecting: frameImage,
    detectError: null,
    detectGeneration: 0,
  };
}

/** Still images use the frame-map pipeline; other formats are parsed by Core. */
export function itemUsesFrameStructure(item: ImportWizardItem): boolean {
  return isFrameImageUpload(item.uploadFile);
}

export function metadataFromItem(item: ImportWizardItem): ImportMetadata | undefined {
  const metadata: ImportMetadata = {
    title: item.title,
    summary: item.summary,
    description: item.description,
    category: item.category,
    series: item.series,
    notes: item.notes,
    tags: splitTags(item.tagsText),
  };
  return normalizeImportMetadata(metadata);
}

export interface BuiltWizardItem {
  manifestItem: ImportManifestItem;
  issues: string[];
}

export function buildWizardManifestItem(item: ImportWizardItem): BuiltWizardItem {
  const built = buildFrameStructure(item.frameForm);
  const usesFrame = itemUsesFrameStructure(item);
  return {
    manifestItem: buildImportManifestItemForUpload(
      item.uploadFile,
      usesFrame ? built.spec : undefined,
      metadataFromItem(item),
      item.extraFiles,
    ),
    issues: usesFrame ? built.issues : [],
  };
}

export function summarizeFrameStructure(summary: FrameStructureSummary): string {
  const parts = [label(FRAME_MODE_LABELS, summary.mode), `${summary.slot_count} 槽`];
  if (summary.empty_slot_count > 0) parts.push(`${summary.empty_slot_count} 空槽`);
  if (summary.cell_width !== undefined && summary.cell_height !== undefined) {
    parts.push(`${summary.cell_width}×${summary.cell_height}`);
  }
  if (summary.playback_frame_count !== undefined) parts.push(`${summary.playback_frame_count} 帧`);
  if (summary.fps !== undefined) parts.push(`${summary.fps} fps`);
  if (summary.frame_durations_ms?.length) {
    parts.push(`逐帧 ${summary.frame_durations_ms.join("/")} ms`);
  }
  if (summary.total_duration_ms !== undefined) {
    parts.push(formatDuration(summary.total_duration_ms));
  }
  if (summary.loop !== undefined) parts.push(summary.loop ? "循环" : "单次");
  if (summary.default_sequence) parts.push(`序列 ${summary.default_sequence}`);
  return parts.join(" · ");
}

export function uploadDisplayName(file: ImportUploadFile): string {
  if (file.name && file.name.trim()) return file.name.trim();
  const parts = file.path.split(/[\\/]+/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? file.path;
}

const UPLOAD_STAGE_LABELS: Record<string, string> = {
  preparing: "准备上传",
  creating: "准备上传",
  scanning: "扫描文件",
  hashing: "校验文件",
  uploading: "上传中",
  sealing: "封存上传",
  completed: "上传完成",
  done: "上传完成",
};

export function uploadStageLabel(stage: string): string {
  if (!stage) return "正在上传";
  return UPLOAD_STAGE_LABELS[stage] ?? stage;
}

export function isTerminalJobStatus(status: string): boolean {
  return (
    status === "succeeded" ||
    status === "partial" ||
    status === "failed" ||
    status === "cancelled"
  );
}

/**
 * Whether an import/commit error means the sealed upload or draft is no longer
 * usable, so the user has to pick files again rather than retry the same draft.
 */
export function requiresFreshUpload(error: ApiError): boolean {
  const reason = errorReason(error);
  if (
    reason === "upload_expired" ||
    reason === "upload_consumed" ||
    reason === "upload_not_sealed" ||
    reason === "draft_expired" ||
    reason === "draft_already_committed"
  ) {
    return true;
  }
  return error.code === "not_found";
}

/** Runs async tasks with at most `limit` in flight, preserving result order. */
export async function runWithConcurrency<T>(
  tasks: readonly (() => Promise<T>)[],
  limit: number,
): Promise<T[]> {
  const results = new Array<T>(tasks.length);
  let next = 0;
  const workerCount = Math.max(1, Math.min(limit, tasks.length));
  const workers = Array.from({ length: workerCount }, async () => {
    while (next < tasks.length) {
      const index = next;
      next += 1;
      results[index] = await tasks[index]();
    }
  });
  await Promise.all(workers);
  return results;
}
