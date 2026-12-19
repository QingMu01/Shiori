/**
 * Pure form-to-request helpers for controlled export and save-as. Path safety,
 * selection validation and limits stay in Core; these helpers only normalize
 * the text fields into the contract's parameter shapes.
 */

import { splitLines } from "./format.ts";
import { splitTags } from "./metadata.ts";
import type {
  ExportItemRequest,
  ExportMode,
  ExportParams,
  ExportScope,
  ExportSelection,
  ExportSpec,
  ImportMetadata,
  Point,
  SaveAsParams,
  SaveAsSelection,
  SaveAsTiming,
} from "./types.ts";

/** Splits comma/newline separated IDs while preserving request order. */
export function parseIdList(text: string): string[] {
  return text
    .split(/[\r\n,，]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export function parseFrameKeys(text: string): string[] {
  return parseIdList(text);
}

export interface DurationParseResult {
  values: number[];
  invalid: boolean;
}

/** Parses positive integer millisecond durations separated by commas or whitespace. */
export function parseDurationList(text: string): DurationParseResult {
  const tokens = text
    .split(/[\r\n,，\s]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
  const values: number[] = [];
  if (tokens.length === 0) return { values, invalid: false };
  for (const token of tokens) {
    if (!/^\d+$/.test(token)) return { values: [], invalid: true };
    const value = Number(token);
    if (!Number.isSafeInteger(value) || value <= 0) return { values: [], invalid: true };
    values.push(value);
  }
  return { values, invalid: false };
}

export interface ExportFormValues {
  rootId: string;
  relativeDir: string;
  mode: string;
  scope: string;
  sequence: string;
  frameKeys: string;
  assetIdsText: string;
  versionId: string;
}

export function normalizeExportMode(mode: string): ExportMode {
  return mode === "source_files" ? "source_files" : "frames";
}

export function normalizeExportScope(scope: string): ExportScope {
  if (scope === "frames" || scope === "all") return scope;
  return "sequence";
}

export function buildExportSpec(
  mode: string,
  scope: string,
  sequence: string,
  frameKeysText: string,
): ExportSpec {
  const resolvedMode = normalizeExportMode(mode);
  const spec: ExportSpec = { mode: resolvedMode, format: "png" };
  if (resolvedMode === "frames") {
    const resolvedScope = normalizeExportScope(scope);
    const selection: ExportSelection = { scope: resolvedScope };
    if (resolvedScope === "sequence") {
      const sequenceName = sequence.trim();
      if (sequenceName) selection.sequence = sequenceName;
    } else if (resolvedScope === "frames") {
      selection.frame_keys = parseFrameKeys(frameKeysText);
    }
    spec.selection = selection;
  }
  return spec;
}

export function buildExportItems(assetIds: string[], versionId: string): ExportItemRequest[] {
  const trimmedVersion = versionId.trim();
  if (assetIds.length === 1 && trimmedVersion) {
    return [{ asset_id: assetIds[0], version_id: trimmedVersion }];
  }
  return assetIds.map((assetId) => ({ asset_id: assetId }));
}

export function buildExportParams(values: ExportFormValues): ExportParams {
  const params: ExportParams = {
    spec: buildExportSpec(values.mode, values.scope, values.sequence, values.frameKeys),
    items: buildExportItems(parseIdList(values.assetIdsText), values.versionId),
  };
  const rootId = values.rootId.trim();
  if (rootId) params.root_id = rootId;
  const relativeDir = values.relativeDir.trim();
  if (relativeDir) params.relative_dir = relativeDir;
  return params;
}

export type TimingMode = "inherit" | "fps" | "durations";

export interface SaveAsMetadataForm {
  title: string;
  summary: string;
  description: string;
  category: string;
  series: string;
  applicableScenes: string;
  avoidScenes: string;
  notes: string;
  tags: string;
}

export function emptySaveAsMetadataForm(): SaveAsMetadataForm {
  return {
    title: "",
    summary: "",
    description: "",
    category: "",
    series: "",
    applicableScenes: "",
    avoidScenes: "",
    notes: "",
    tags: "",
  };
}

export function buildSaveAsMetadata(form: SaveAsMetadataForm): ImportMetadata | undefined {
  const metadata: ImportMetadata = {};
  if (form.title.trim()) metadata.title = form.title.trim();
  if (form.summary.trim()) metadata.summary = form.summary.trim();
  if (form.description.trim()) metadata.description = form.description.trim();
  if (form.category.trim()) metadata.category = form.category.trim();
  if (form.series.trim()) metadata.series = form.series.trim();
  const scenes = splitLines(form.applicableScenes);
  if (scenes.length > 0) metadata.applicable_scenes = scenes;
  const avoid = splitLines(form.avoidScenes);
  if (avoid.length > 0) metadata.avoid_scenes = avoid;
  if (form.notes.trim()) metadata.notes = form.notes.trim();
  const tags = splitTags(form.tags);
  if (tags.length > 0) metadata.tags = tags;
  return Object.keys(metadata).length > 0 ? metadata : undefined;
}

export function parsePivot(xText: string, yText: string): { pivot?: Point; error?: string } {
  const x = xText.trim();
  const y = yText.trim();
  if (!x && !y) return {};
  if (!x || !y) return { error: "pivot 需要同时填写 x 与 y" };
  if (!/^-?\d+$/.test(x) || !/^-?\d+$/.test(y)) return { error: "pivot 坐标必须是整数" };
  const pivotX = Number(x);
  const pivotY = Number(y);
  if (!Number.isSafeInteger(pivotX) || !Number.isSafeInteger(pivotY)) {
    return { error: "pivot 坐标必须是整数" };
  }
  return { pivot: { x: pivotX, y: pivotY } };
}

export interface SaveAsTimingInput {
  mode: TimingMode;
  fpsText: string;
  durationsText: string;
  loop: boolean;
  pivotX: string;
  pivotY: string;
}

export function buildSaveAsTiming(input: SaveAsTimingInput): { timing?: SaveAsTiming; error?: string } {
  if (input.mode === "inherit") return {};
  const pivot = parsePivot(input.pivotX, input.pivotY);
  if (pivot.error) return { error: pivot.error };

  if (input.mode === "fps") {
    const trimmed = input.fpsText.trim();
    const fps = Number(trimmed);
    if (trimmed === "" || !Number.isFinite(fps) || fps <= 0) {
      return { error: "FPS 必须是大于 0 的数值" };
    }
    const timing: SaveAsTiming = { fps, loop: input.loop };
    if (pivot.pivot) timing.pivot = pivot.pivot;
    return { timing };
  }

  const durations = parseDurationList(input.durationsText);
  if (durations.invalid || durations.values.length === 0) {
    return { error: "逐帧时长必须是以逗号或空格分隔的正整数毫秒" };
  }
  const timing: SaveAsTiming = { frame_durations_ms: durations.values, loop: input.loop };
  if (pivot.pivot) timing.pivot = pivot.pivot;
  return { timing };
}

export interface SaveAsSelectionInput extends SaveAsTimingInput {
  scope: string;
  sequence: string;
  frameKeys: string;
}

export function buildSaveAsSelection(input: SaveAsSelectionInput): { selection?: SaveAsSelection; error?: string } {
  if (input.scope === "all") {
    return { selection: { scope: "all" } };
  }
  if (input.scope === "frames") {
    const keys = parseFrameKeys(input.frameKeys);
    if (keys.length === 0) return { error: "按帧选择时至少需要一个 frame_key" };
    const timing = buildSaveAsTiming(input);
    if (timing.error) return { error: timing.error };
    const selection: SaveAsSelection = { scope: "frames", frame_keys: keys };
    if (timing.timing) selection.timing = timing.timing;
    return { selection };
  }
  if (input.scope === "sequence") {
    const selection: SaveAsSelection = { scope: "sequence" };
    const sequenceName = input.sequence.trim();
    if (sequenceName) selection.sequence = sequenceName;
    return { selection };
  }
  return { error: "不支持的选择范围" };
}

export interface SaveAsFormValues {
  assetId: string;
  versionId: string;
  scope: string;
  sequence: string;
  frameKeys: string;
  timingMode: TimingMode;
  fps: string;
  durations: string;
  loop: boolean;
  pivotX: string;
  pivotY: string;
  placement: string;
  metadata: SaveAsMetadataForm;
  deliveryId: string;
  deliveryItemIndex: string;
}

export function buildSaveAsParams(values: SaveAsFormValues): { params?: SaveAsParams; error?: string } {
  const assetId = values.assetId.trim();
  if (!assetId) return { error: "请填写来源资产 ID" };

  const deliveryId = values.deliveryId.trim();
  const deliveryIndexText = values.deliveryItemIndex.trim();
  if ((deliveryId && !deliveryIndexText) || (!deliveryId && deliveryIndexText)) {
    return { error: "delivery_id 与 delivery_item_index 必须同时填写或同时留空" };
  }
  let deliveryItemIndex: number | undefined;
  if (deliveryIndexText) {
    if (!/^\d+$/.test(deliveryIndexText)) return { error: "delivery_item_index 必须是非负整数" };
    deliveryItemIndex = Number(deliveryIndexText);
    if (!Number.isSafeInteger(deliveryItemIndex)) return { error: "delivery_item_index 必须是非负整数" };
  }

  const selection = buildSaveAsSelection({
    scope: values.scope,
    sequence: values.sequence,
    frameKeys: values.frameKeys,
    mode: values.timingMode,
    fpsText: values.fps,
    durationsText: values.durations,
    loop: values.loop,
    pivotX: values.pivotX,
    pivotY: values.pivotY,
  });
  if (selection.error) return { error: selection.error };

  const params: SaveAsParams = { asset_id: assetId, selection: selection.selection };
  const versionId = values.versionId.trim();
  if (versionId) params.version_id = versionId;

  const placementPath = values.placement.trim();
  if (placementPath) params.placement = { path: placementPath };

  const metadata = buildSaveAsMetadata(values.metadata);
  if (metadata) params.metadata = metadata;

  if (deliveryId && deliveryItemIndex !== undefined) {
    params.delivery_id = deliveryId;
    params.delivery_item_index = deliveryItemIndex;
  }
  return { params };
}
