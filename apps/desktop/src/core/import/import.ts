/**
 * Pure assembly helpers for the import form: manifest item, placement and
 * preview options. Core owns all path, metadata and frame validation rules.
 */

import { splitTags } from "../assets/metadata.ts";
import type {
  FileRole,
  FrameStructureSpec,
  ImportManifestFile,
  ImportManifestItem,
  ImportMetadata,
  ImportPreviewOptions,
  PreviewBackground,
} from "../types/index.ts";

export interface ImportFileForm {
  role: FileRole | string;
  source: string;
  name: string;
}

export interface ImportManifestForm {
  source: string;
  files: ImportFileForm[];
  title: string;
  summary: string;
  description: string;
  tags: string;
  placement: string;
}

export const ADDITIONAL_FILE_ROLES: readonly FileRole[] = [
  "attachment",
  "atlas_metadata",
  "texture",
  "skeleton",
  "other",
];

export function defaultImportManifestForm(): ImportManifestForm {
  return {
    source: "",
    files: [],
    title: "",
    summary: "",
    description: "",
    tags: "",
    placement: "/",
  };
}

export function buildImportManifestItem(
  form: ImportManifestForm,
  frameStructure?: FrameStructureSpec,
): ImportManifestItem {
  const item: ImportManifestItem = {
    source: form.source.trim(),
  };
  if (frameStructure) item.frame_structure = frameStructure;
  const files: ImportManifestFile[] = [];
  for (const file of form.files) {
    const role = file.role.trim();
    const source = file.source.trim();
    if (!role || !source) continue;
    const entry: ImportManifestFile = { role: role as FileRole, source };
    const name = file.name.trim();
    if (name) entry.name = name;
    files.push(entry);
  }
  if (files.length > 0) item.files = files;

  const metadata: ImportMetadata = {};
  if (form.title.trim()) metadata.title = form.title.trim();
  if (form.summary.trim()) metadata.summary = form.summary.trim();
  if (form.description.trim()) metadata.description = form.description.trim();
  const tags = splitTags(form.tags);
  if (tags.length > 0) metadata.tags = tags;
  if (Object.keys(metadata).length > 0) item.metadata = metadata;

  const placement = form.placement.trim();
  if (placement) item.placement = { path: placement };
  return item;
}

function parseIntegerText(text: string): number | undefined {
  const trimmed = text.trim();
  if (!/^[+-]?\d+$/.test(trimmed)) return undefined;
  const value = Number(trimmed);
  return Number.isSafeInteger(value) ? value : undefined;
}

export function buildPreviewOptions(
  background: PreviewBackground,
  columnsText: string,
  renderPreviews = true,
): ImportPreviewOptions {
  const options: ImportPreviewOptions = { background };
  const columns = parseIntegerText(columnsText);
  if (columns !== undefined) options.columns = columns;
  if (!renderPreviews) options.render_previews = false;
  return options;
}
