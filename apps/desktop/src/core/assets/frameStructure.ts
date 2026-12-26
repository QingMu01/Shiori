/**
 * Pure helpers for the import frame-structure editor and draft playback.
 *
 * They only assemble request payloads and compute display timing. Every frame
 * geometry and sequence rule (§9.1) is validated by Core and returned as a
 * per-item error; numeric fields that cannot be parsed are reported as local
 * syntax issues instead of being guessed.
 */

import type {
  FrameSpec,
  FrameStructureMode,
  FrameStructureSpec,
  GridSpec,
  Point,
  Rect,
  SequenceSpec,
  Size,
} from "../types/index.ts";

export interface GridForm {
  columns: string;
  rows: string;
  originX: string;
  originY: string;
  cellW: string;
  cellH: string;
  gapX: string;
  gapY: string;
  order: GridSpec["order"];
}

export interface FrameForm {
  key: string;
  source_file: string;
  source_file_ordinal: string;
  x: string;
  y: string;
  width: string;
  height: string;
  rotated: boolean;
  empty: boolean;
  trimX: string;
  trimY: string;
  trimWidth: string;
  trimHeight: string;
  sourceWidth: string;
  sourceHeight: string;
  pivotX: string;
  pivotY: string;
}

export type SequenceTimingMode = "fps" | "frame_durations_ms";

export interface SequenceForm {
  name: string;
  frames: string;
  timingMode: SequenceTimingMode;
  fps: string;
  durations: string;
  loop: boolean;
  pivotX: string;
  pivotY: string;
}

export interface FrameStructureForm {
  mode: FrameStructureMode;
  grid: GridForm;
  emptyKeys: string;
  frames: FrameForm[];
  sequences: SequenceForm[];
}

export interface FrameStructureBuild {
  spec: FrameStructureSpec;
  issues: string[];
}

export interface FramesJsonParseResult {
  frames: FrameSpec[] | null;
  error: string | null;
}

function numberText(value: number | undefined): string {
  return value === undefined ? "" : String(value);
}

export function emptyGridForm(): GridForm {
  return {
    columns: "",
    rows: "",
    originX: "0",
    originY: "0",
    cellW: "",
    cellH: "",
    gapX: "0",
    gapY: "0",
    order: "row_major",
  };
}

export function emptyFrameForm(): FrameForm {
  return {
    key: "",
    source_file: "primary",
    source_file_ordinal: "0",
    x: "",
    y: "",
    width: "",
    height: "",
    rotated: false,
    empty: false,
    trimX: "",
    trimY: "",
    trimWidth: "",
    trimHeight: "",
    sourceWidth: "",
    sourceHeight: "",
    pivotX: "",
    pivotY: "",
  };
}

export function emptySequenceForm(): SequenceForm {
  return {
    name: "default",
    frames: "",
    timingMode: "fps",
    fps: "12",
    durations: "",
    loop: false,
    pivotX: "",
    pivotY: "",
  };
}

export function defaultFrameStructureForm(): FrameStructureForm {
  return {
    mode: "single",
    grid: emptyGridForm(),
    emptyKeys: "",
    frames: [],
    sequences: [],
  };
}

export function frameFormFromSpec(frame: FrameSpec): FrameForm {
  return {
    key: frame.key,
    source_file: frame.source_file ?? "primary",
    source_file_ordinal: numberText(frame.source_file_ordinal ?? 0),
    x: numberText(frame.rect?.x),
    y: numberText(frame.rect?.y),
    width: numberText(frame.rect?.width),
    height: numberText(frame.rect?.height),
    rotated: frame.rotated === true,
    empty: frame.empty === true,
    trimX: numberText(frame.trim?.x),
    trimY: numberText(frame.trim?.y),
    trimWidth: numberText(frame.trim?.width),
    trimHeight: numberText(frame.trim?.height),
    sourceWidth: numberText(frame.source_size?.width),
    sourceHeight: numberText(frame.source_size?.height),
    pivotX: numberText(frame.pivot?.x),
    pivotY: numberText(frame.pivot?.y),
  };
}

export function sequenceFormFromSpec(sequence: SequenceSpec): SequenceForm {
  return {
    name: sequence.name,
    frames: sequence.frames.join(", "),
    timingMode: sequence.frame_durations_ms !== undefined ? "frame_durations_ms" : "fps",
    fps: numberText(sequence.fps),
    durations: (sequence.frame_durations_ms ?? []).join(", "),
    loop: sequence.loop,
    pivotX: numberText(sequence.pivot?.x),
    pivotY: numberText(sequence.pivot?.y),
  };
}

export function formFromSpec(spec: FrameStructureSpec): FrameStructureForm {
  return {
    mode: spec.mode,
    grid: spec.grid
      ? {
          columns: numberText(spec.grid.columns),
          rows: numberText(spec.grid.rows),
          originX: numberText(spec.grid.origin[0]),
          originY: numberText(spec.grid.origin[1]),
          cellW: numberText(spec.grid.cell[0]),
          cellH: numberText(spec.grid.cell[1]),
          gapX: numberText(spec.grid.gap[0]),
          gapY: numberText(spec.grid.gap[1]),
          order: spec.grid.order,
        }
      : emptyGridForm(),
    emptyKeys: (spec.empty_keys ?? []).join(", "),
    frames: (spec.frames ?? []).map(frameFormFromSpec),
    sequences: (spec.sequences ?? []).map(sequenceFormFromSpec),
  };
}

export interface GridCellSuggestion {
  width: number;
  height: number;
}

/**
 * Fills a regular grid's cell size by evenly dividing the whole source image.
 * Regular grids never carry an origin or gap; flooring leaves the remainder as
 * the reported right/bottom margin instead of inventing extra pixels.
 */
export function autoGridCell(
  grid: GridForm,
  source: { width: number; height: number },
): GridCellSuggestion | null {
  if (
    !Number.isSafeInteger(source.width) ||
    !Number.isSafeInteger(source.height) ||
    source.width <= 0 ||
    source.height <= 0
  ) {
    return null;
  }
  const columns = parseIntText(grid.columns);
  const rows = parseIntText(grid.rows);
  if (columns === undefined || rows === undefined || columns <= 0 || rows <= 0) {
    return null;
  }
  const width = Math.floor(source.width / columns);
  const height = Math.floor(source.height / rows);
  if (width <= 0 || height <= 0) return null;
  return { width, height };
}

export function splitKeyList(text: string): string[] {
  return text
    .split(/[\r\n,，]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

/** Parses signed integer form text; blank or non-integer yields undefined. */
function parseIntText(text: string): number | undefined {
  const trimmed = text.trim();
  if (!/^[+-]?\d+$/.test(trimmed)) return undefined;
  const value = Number(trimmed);
  return Number.isSafeInteger(value) ? value : undefined;
}

function parseNumberText(text: string): number | undefined {
  const trimmed = text.trim();
  if (trimmed === "") return undefined;
  const value = Number(trimmed);
  return Number.isFinite(value) ? value : undefined;
}

function parseIntegerList(text: string): { values: number[]; invalid: boolean } {
  const tokens = text.split(/[\s,，]+/).filter((token) => token.length > 0);
  const values: number[] = [];
  let invalid = false;
  for (const token of tokens) {
    const value = parseIntText(token);
    if (value === undefined) invalid = true;
    else values.push(value);
  }
  return { values, invalid };
}

function hasAnyText(texts: readonly string[]): boolean {
  return texts.some((text) => text.trim() !== "");
}

function parseRect(
  values: readonly string[],
  label: string,
  slot: number,
  issues: string[],
): Rect | undefined {
  if (!hasAnyText(values)) return undefined;
  const parsed = values.map(parseIntText);
  if (parsed.some((value) => value === undefined)) {
    issues.push(`帧 ${slot + 1} 的${label}不完整或不是整数`);
    return undefined;
  }
  return { x: parsed[0]!, y: parsed[1]!, width: parsed[2]!, height: parsed[3]! };
}

function parseSize(
  values: readonly string[],
  label: string,
  slot: number,
  issues: string[],
): Size | undefined {
  if (!hasAnyText(values)) return undefined;
  const parsed = values.map(parseIntText);
  if (parsed.some((value) => value === undefined)) {
    issues.push(`帧 ${slot + 1} 的${label}不完整或不是整数`);
    return undefined;
  }
  return { width: parsed[0]!, height: parsed[1]! };
}

function parsePoint(
  values: readonly string[],
  label: string,
  slot: number,
  issues: string[],
): Point | undefined {
  if (!hasAnyText(values)) return undefined;
  const parsed = values.map(parseIntText);
  if (parsed.some((value) => value === undefined)) {
    issues.push(`帧 ${slot + 1} 的${label}不完整或不是整数`);
    return undefined;
  }
  return { x: parsed[0]!, y: parsed[1]! };
}

function gridFromForm(grid: GridForm, issues: string[]): GridSpec | undefined {
  const fields: [string, string, number | undefined][] = [
    ["columns", grid.columns, parseIntText(grid.columns)],
    ["rows", grid.rows, parseIntText(grid.rows)],
    ["origin.x", grid.originX, parseIntText(grid.originX)],
    ["origin.y", grid.originY, parseIntText(grid.originY)],
    ["cell.width", grid.cellW, parseIntText(grid.cellW)],
    ["cell.height", grid.cellH, parseIntText(grid.cellH)],
    ["gap.x", grid.gapX, parseIntText(grid.gapX)],
    ["gap.y", grid.gapY, parseIntText(grid.gapY)],
  ];
  const missing = fields.filter(([, , value]) => value === undefined).map(([name]) => name);
  if (missing.length > 0) {
    issues.push(`网格参数不完整或不是整数：${missing.join("、")}`);
    return undefined;
  }
  const value = (name: string): number => fields.find(([field]) => field === name)![2]!;
  return {
    columns: value("columns"),
    rows: value("rows"),
    origin: [value("origin.x"), value("origin.y")],
    cell: [value("cell.width"), value("cell.height")],
    gap: [value("gap.x"), value("gap.y")],
    order: grid.order,
  };
}

function frameFromForm(frame: FrameForm, slot: number, issues: string[]): FrameSpec {
  const spec: FrameSpec = { key: frame.key.trim() };
  const sourceFile = frame.source_file.trim();
  // `primary` is the contract default for an omitted source_file.
  if (sourceFile && sourceFile !== "primary") {
    spec.source_file = sourceFile as FrameSpec["source_file"];
  }
  if (frame.source_file_ordinal.trim() !== "") {
    const ordinal = parseIntText(frame.source_file_ordinal);
    if (ordinal === undefined) issues.push(`帧 ${slot + 1} 的源文件序号不是整数`);
    else if (ordinal !== 0) spec.source_file_ordinal = ordinal;
  }
  const rect = parseRect([frame.x, frame.y, frame.width, frame.height], "矩形", slot, issues);
  if (rect) spec.rect = rect;
  if (frame.rotated) spec.rotated = true;
  if (frame.empty) spec.empty = true;
  const trim = parseRect(
    [frame.trimX, frame.trimY, frame.trimWidth, frame.trimHeight],
    "裁边",
    slot,
    issues,
  );
  if (trim) spec.trim = trim;
  const sourceSize = parseSize([frame.sourceWidth, frame.sourceHeight], "源尺寸", slot, issues);
  if (sourceSize) spec.source_size = sourceSize;
  const pivot = parsePoint([frame.pivotX, frame.pivotY], "pivot", slot, issues);
  if (pivot) spec.pivot = pivot;
  return spec;
}

function sequenceFromForm(sequence: SequenceForm, slot: number, issues: string[]): SequenceSpec {
  const name = sequence.name.trim();
  const spec: SequenceSpec = {
    name,
    frames: splitKeyList(sequence.frames),
    loop: sequence.loop,
  };
  if (sequence.timingMode === "fps") {
    const fps = parseNumberText(sequence.fps);
    if (fps === undefined) issues.push(`序列 ${name || slot + 1} 的 FPS 不是有效数字`);
    else spec.fps = fps;
  } else {
    const parsed = parseIntegerList(sequence.durations);
    if (parsed.invalid) issues.push(`序列 ${name || slot + 1} 的逐帧时长包含非整数项`);
    else spec.frame_durations_ms = parsed.values;
  }
  const pivotValues = [sequence.pivotX, sequence.pivotY];
  if (hasAnyText(pivotValues)) {
    const parsedPivot = pivotValues.map(parseIntText);
    if (parsedPivot.some((value) => value === undefined)) {
      issues.push(`序列 ${name || slot + 1} 的 pivot 不完整或不是整数`);
    } else {
      spec.pivot = { x: parsedPivot[0]!, y: parsedPivot[1]! };
    }
  }
  return spec;
}

export function buildFrameStructure(form: FrameStructureForm): FrameStructureBuild {
  const issues: string[] = [];
  if (form.mode === "single") {
    return { spec: { mode: "single" }, issues };
  }
  const sequences = form.sequences.map((sequence, index) =>
    sequenceFromForm(sequence, index, issues),
  );
  if (form.mode === "grid") {
    const grid = gridFromForm(form.grid, issues);
    const emptyKeys = splitKeyList(form.emptyKeys);
    const spec: FrameStructureSpec = { mode: "grid", sequences };
    if (grid) spec.grid = grid;
    if (emptyKeys.length > 0) spec.empty_keys = emptyKeys;
    return { spec, issues };
  }
  const frames = form.frames.map((frame, slot) => frameFromForm(frame, slot, issues));
  return { spec: { mode: form.mode, frames, sequences }, issues };
}

export function formatFramesJson(frames: readonly FrameSpec[]): string {
  return JSON.stringify(frames, null, 2);
}

export function parseFramesJson(text: string): FramesJsonParseResult {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    return {
      frames: null,
      error: `JSON 解析失败：${error instanceof Error ? error.message : String(error)}`,
    };
  }
  if (!Array.isArray(parsed)) {
    return { frames: null, error: "帧列表必须是 JSON 数组。" };
  }
  if (!parsed.every((item) => typeof item === "object" && item !== null && !Array.isArray(item))) {
    return { frames: null, error: "帧列表中的每一项必须是对象。" };
  }
  return { frames: parsed as FrameSpec[], error: null };
}

/** Frame keys generated by a grid, matching the contract's key width rule. */
export function gridSlotKeys(columns: number, rows: number): string[] {
  const count = columns * rows;
  if (!Number.isSafeInteger(count) || count <= 0) return [];
  const width = Math.max(2, String(count - 1).length);
  const keys: string[] = [];
  for (let index = 0; index < count; index += 1) {
    keys.push(`f${String(index).padStart(width, "0")}`);
  }
  return keys;
}

export interface PlaybackStep {
  position: number;
  frame_key: string;
  start_ms: number;
  duration_ms: number;
}

export interface PlaybackCursor {
  step: PlaybackStep | null;
  finished: boolean;
}

export function playbackTimeline(
  sequence: Pick<SequenceSpec, "frames" | "fps" | "frame_durations_ms">,
): PlaybackStep[] {
  const frames = sequence.frames;
  if (frames.length === 0) return [];
  let durations: number[] | null = null;
  if (
    Array.isArray(sequence.frame_durations_ms) &&
    sequence.frame_durations_ms.length === frames.length &&
    sequence.frame_durations_ms.every((value) => Number.isFinite(value) && value >= 0)
  ) {
    durations = sequence.frame_durations_ms;
  } else if (
    typeof sequence.fps === "number" &&
    Number.isFinite(sequence.fps) &&
    sequence.fps > 0
  ) {
    const fps = sequence.fps;
    durations = frames.map(() => 1000 / fps);
  }
  if (durations === null) return [];
  let start = 0;
  return frames.map((frame_key, position) => {
    const duration_ms = durations[position];
    const step: PlaybackStep = {
      position,
      frame_key,
      start_ms: start,
      duration_ms,
    };
    start += duration_ms;
    return step;
  });
}

export function timelineDurationMs(steps: readonly PlaybackStep[]): number {
  const last = steps[steps.length - 1];
  return last ? last.start_ms + last.duration_ms : 0;
}

export function playbackCursorAt(
  steps: readonly PlaybackStep[],
  elapsedMs: number,
  loop: boolean,
): PlaybackCursor {
  if (steps.length === 0) return { step: null, finished: true };
  const total = timelineDurationMs(steps);
  if (!(total > 0)) return { step: steps[0] ?? null, finished: true };
  let time = Number.isFinite(elapsedMs) && elapsedMs > 0 ? elapsedMs : 0;
  if (time >= total) {
    if (loop) {
      time %= total;
    } else {
      return { step: steps[steps.length - 1] ?? null, finished: true };
    }
  }
  const step = steps.find((item) => time < item.start_ms + item.duration_ms) ?? steps[steps.length - 1] ?? null;
  return { step, finished: false };
}
