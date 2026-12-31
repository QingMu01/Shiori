/** Pure helpers for the desktop import wizard: file names, selection checks and upload grouping. */

import type {
  FileRole,
  FrameStructureSpec,
  ImportManifestFile,
  ImportManifestItem,
  ImportMetadata,
  ImportUploadBatch,
  ImportUploadFile,
} from "../types/index.ts";

/** Still images use the frame-map/preview pipeline; other formats are parsed by Core content parsers. */
export const SUPPORTED_IMAGE_EXTENSIONS = [".png", ".jpg", ".jpeg", ".psd"] as const;

/** Mirrors the desktop batch and controlled-upload limits shown in the wizard. */
export const MAX_UPLOAD_BATCH_FILES = 100;
export const MAX_UPLOAD_BATCH_ITEMS = 100;
export const MAX_UPLOAD_BATCH_BYTES = 512 * 1024 * 1024;
export const MAX_IMPORT_FILES = 25_000;
export const MAX_IMPORT_FILE_BYTES = 512 * 1024 * 1024;
export const MAX_IMPORT_TOTAL_BYTES = 8 * 1024 * 1024 * 1024;
export const IMPORT_LIMIT_HINT =
  "超过 100 个素材或 512 MiB 会自动分批上传；单次最多 25000 个文件、总计 8 GiB，单个文件不超过 512 MiB。";

export interface PreparedImportItem {
  file: ImportUploadFile;
  batchIndex: number;
}

export interface UploadAsset {
  primary: ImportUploadFile;
  extraFiles: ImportUploadFile[];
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

/**
 * Groups uploaded files into manifest assets. Files sharing `package_id`
 * form one asset (primary first, then companion files); standalone files each
 * form one asset. A package stays within one upload session by construction.
 */
export function groupUploadAssets(batches: readonly ImportUploadBatch[]): UploadAsset[] {
  const assets: UploadAsset[] = [];
  batches.forEach((batch, batchIndex) => {
    const packages = new Map<string, ImportUploadFile[]>();
    const order: { packageId?: string; file?: ImportUploadFile }[] = [];
    for (const file of batch.files) {
      if (file.package_id) {
        const list = packages.get(file.package_id);
        if (list) {
          list.push(file);
        } else {
          packages.set(file.package_id, [file]);
          order.push({ packageId: file.package_id });
        }
      } else {
        order.push({ file });
      }
    }
    for (const entry of order) {
      if (entry.file) {
        assets.push({ primary: entry.file, extraFiles: [], batchIndex });
        continue;
      }
      const files = entry.packageId ? packages.get(entry.packageId) : undefined;
      if (!files || files.length === 0) continue;
      const primary = files.find((file) => file.role === "primary") ?? files[0];
      const extraFiles = files.filter((file) => file !== primary);
      assets.push({ primary, extraFiles, batchIndex });
    }
  });
  return assets;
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

/** Explicit files are accepted with any extension; Core stores unknown formats as opaque. */
export function isSupportedImportPath(path: string): boolean {
  return fileExtension(path).length > 0;
}

/** Backwards-compatible alias for the broadened path check. */
export function isSupportedImagePath(path: string): boolean {
  return isSupportedImportPath(path);
}

/** Whether the file goes through the still-image frame map pipeline. */
export function isFrameImageUpload(file: Pick<ImportUploadFile, "name" | "path"> | string): boolean {
  const name = typeof file === "string" ? file : (file.name ?? file.path);
  return (SUPPORTED_IMAGE_EXTENSIONS as readonly string[]).includes(fileExtension(name));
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
    if (isSupportedImportPath(path)) valid.push(path);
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
    issues.push(`有 ${summary.unsupported.length} 个条目缺少文件扩展名，无法识别为素材文件。`);
  }
  if (summary.duplicates.length > 0) {
    issues.push(`已忽略 ${summary.duplicates.length} 个重复选择的文件。`);
  }
  if (summary.total === 0) issues.push("请选择至少一个素材文件或文件夹。");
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
  frameStructure?: FrameStructureSpec,
  metadata?: ImportMetadata,
  extraFiles: readonly ImportUploadFile[] = [],
): ImportManifestItem {
  const item: ImportManifestItem = {
    source: uploadFile.path.trim(),
  };
  if (frameStructure && isFrameImageUpload(uploadFile)) {
    item.frame_structure = frameStructure;
  }
  const files: ImportManifestFile[] = [];
  for (const file of extraFiles) {
    const role = (file.role ?? "attachment") as FileRole;
    const entry: ImportManifestFile = {
      role,
      source: file.path.trim(),
    };
    const name = (file.name ?? "").trim();
    if (name) entry.name = name;
    files.push(entry);
  }
  if (files.length > 0) item.files = files;
  const cleaned = normalizeImportMetadata(metadata);
  if (cleaned) item.metadata = cleaned;
  return item;
}
