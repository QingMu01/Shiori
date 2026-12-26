/** Pure helpers for the desktop import wizard: file names, PNG checks and upload manifest items. */

import type {
  FrameStructureSpec,
  ImportManifestItem,
  ImportMetadata,
  ImportUploadBatch,
  ImportUploadFile,
} from "../types/index.ts";

export const SUPPORTED_IMAGE_EXTENSIONS = [".png"] as const;

/** Mirrors the desktop batch and controlled-upload limits shown in the wizard. */
export const MAX_UPLOAD_BATCH_FILES = 100;
export const MAX_UPLOAD_BATCH_BYTES = 256 * 1024 * 1024;
export const MAX_IMPORT_FILES = 1000;
export const MAX_IMPORT_FILE_BYTES = 64 * 1024 * 1024;
export const MAX_IMPORT_TOTAL_BYTES = 2 * 1024 * 1024 * 1024;
export const IMPORT_LIMIT_HINT =
  "超过 100 个文件或 256 MiB 会自动分批上传；单次最多 1000 个文件、总计 2 GiB，单个文件不超过 64 MiB。";

export interface PreparedImportItem {
  file: ImportUploadFile;
  batchIndex: number;
}

/** Flattens upload batches in order while remembering each file's batch. */
export function flattenUploadBatches(
  batches: readonly ImportUploadBatch[],
): PreparedImportItem[] {
  const items: PreparedImportItem[] = [];
  batches.forEach((batch, batchIndex) => {
    for (const file of batch.files) items.push({ file, batchIndex });
  });
  return items;
}

/** Index of the first flattened item belonging to `batchIndex`. */
export function batchItemOffset(
  batches: readonly ImportUploadBatch[],
  batchIndex: number,
): number {
  let offset = 0;
  for (let index = 0; index < batchIndex && index < batches.length; index += 1) {
    offset += batches[index].files.length;
  }
  return offset;
}

function baseName(path: string): string {
  const trimmed = path.trim();
  if (!trimmed) return "";
  const parts = trimmed.split(/[\\/]+/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? "";
}

/** Default title for a selected file: its basename without extension. */
export function defaultAssetTitle(fileName: string): string {
  const base = baseName(fileName);
  if (!base) return "未命名素材";
  const dot = base.lastIndexOf(".");
  const stem = dot > 0 ? base.slice(0, dot) : base;
  const trimmed = stem.trim();
  return trimmed || "未命名素材";
}

export function fileExtension(path: string): string {
  const base = baseName(path);
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(dot).toLowerCase() : "";
}

export function isSupportedImagePath(path: string): boolean {
  return (SUPPORTED_IMAGE_EXTENSIONS as readonly string[]).includes(fileExtension(path));
}

export interface ImportSelectionSummary {
  total: number;
  valid: string[];
  unsupported: string[];
  duplicates: string[];
}

/** Client-side precheck before handing paths to the Rust upload command. */
export function summarizeImportSelection(paths: readonly string[]): ImportSelectionSummary {
  const normalized = paths.map((path) => path.trim()).filter((path) => path.length > 0);
  const seen = new Set<string>();
  const duplicateSet = new Set<string>();
  const valid: string[] = [];
  const unsupported: string[] = [];
  for (const path of normalized) {
    if (seen.has(path)) {
      duplicateSet.add(path);
      continue;
    }
    seen.add(path);
    if (isSupportedImagePath(path)) valid.push(path);
    else unsupported.push(path);
  }
  const supportedKeys = new Set(valid);
  const duplicates = [...duplicateSet].filter((path) => supportedKeys.has(path));
  return {
    total: normalized.length,
    valid,
    unsupported,
    duplicates,
  };
}

export function importSelectionIssues(summary: ImportSelectionSummary): string[] {
  const issues: string[] = [];
  if (summary.unsupported.length > 0) {
    issues.push(`当前仅支持 PNG 图片，请移除不支持的条目（${summary.unsupported.length} 个）。`);
  }
  if (summary.duplicates.length > 0) {
    issues.push(`已忽略 ${summary.duplicates.length} 个重复选择的文件。`);
  }
  if (summary.total === 0) issues.push("请选择至少一张 PNG 图片。");
  return issues;
}

export function normalizeImportMetadata(metadata?: ImportMetadata): ImportMetadata | undefined {
  if (!metadata) return undefined;
  const cleaned: ImportMetadata = {};
  const stringFields = ["title", "summary", "description", "category", "series", "notes"] as const;
  for (const field of stringFields) {
    const value = metadata[field];
    if (typeof value === "string" && value.trim()) cleaned[field] = value.trim();
  }
  const listFields = ["applicable_scenes", "avoid_scenes", "tags"] as const;
  for (const field of listFields) {
    const values = metadata[field];
    if (!Array.isArray(values)) continue;
    const list: string[] = [];
    for (const entry of values) {
      if (typeof entry !== "string") continue;
      const trimmed = entry.trim();
      if (trimmed && !list.includes(trimmed)) list.push(trimmed);
    }
    if (list.length > 0) cleaned[field] = list;
  }
  return Object.keys(cleaned).length > 0 ? cleaned : undefined;
}

/** Manifest item for a sealed upload file; placement comes from the upload session. */
export function buildImportManifestItemForUpload(
  uploadFile: ImportUploadFile,
  frameStructureSpec: FrameStructureSpec,
  metadata?: ImportMetadata,
): ImportManifestItem {
  const item: ImportManifestItem = {
    source: uploadFile.path.trim(),
    frame_structure: frameStructureSpec,
  };
  const cleaned = normalizeImportMetadata(metadata);
  if (cleaned) item.metadata = cleaned;
  return item;
}
