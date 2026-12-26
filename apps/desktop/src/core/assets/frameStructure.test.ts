import assert from "node:assert/strict";
import { test } from "node:test";

import {
  autoGridCell,
  buildFrameStructure,
  defaultFrameStructureForm,
  emptyFrameForm,
  formFromSpec,
  formatFramesJson,
  frameFormFromSpec,
  gridSlotKeys,
  parseFramesJson,
  playbackCursorAt,
  playbackTimeline,
  splitKeyList,
  timelineDurationMs,
} from "./frameStructure.ts";
import type { FrameStructureSpec } from "../types/index.ts";

test("the default form builds a single-mode frame structure", () => {
  const built = buildFrameStructure(defaultFrameStructureForm());
  assert.deepEqual(built, { spec: { mode: "single" }, issues: [] });
});

test("splitKeyList accepts commas, newlines and full-width commas", () => {
  assert.deepEqual(splitKeyList("f00, f01\nf02，f03\n\n"), ["f00", "f01", "f02", "f03"]);
  assert.deepEqual(splitKeyList("   "), []);
});

test("a detected grid candidate round-trips through the form", () => {
  const spec: FrameStructureSpec = {
    mode: "grid",
    grid: {
      columns: 4,
      rows: 2,
      origin: [0, 0],
      cell: [64, 64],
      gap: [0, 0],
      order: "row_major",
    },
    empty_keys: ["f07"],
    sequences: [{ name: "default", frames: ["f00", "f01"], fps: 12, loop: false }],
  };
  const form = formFromSpec(spec);
  assert.equal(form.mode, "grid");
  assert.equal(form.grid.columns, "4");
  assert.equal(form.emptyKeys, "f07");
  assert.equal(form.sequences[0]?.timingMode, "fps");
  assert.equal(form.sequences[0]?.pivotX, "");
  const built = buildFrameStructure(form);
  assert.deepEqual(built.issues, []);
  assert.deepEqual(built.spec, spec);
});

test("autoGridCell divides the whole source image for regular grids", () => {
  const grid = defaultFrameStructureForm().grid;
  grid.columns = "4";
  grid.rows = "2";
  assert.deepEqual(autoGridCell(grid, { width: 256, height: 128 }), {
    width: 64,
    height: 64,
  });
  // Non-divisible sources leave the remainder as margin instead of rounding up.
  grid.columns = "3";
  grid.rows = "2";
  // Stale offset fields are ignored; regular grids only use the full image.
  grid.originX = "7";
  grid.originY = "5";
  grid.gapX = "4";
  grid.gapY = "4";
  assert.deepEqual(autoGridCell(grid, { width: 20, height: 13 }), {
    width: 6,
    height: 6,
  });
  grid.columns = "0";
  assert.equal(autoGridCell(grid, { width: 20, height: 13 }), null);
  grid.columns = "10";
  grid.rows = "1";
  assert.equal(autoGridCell(grid, { width: 5, height: 5 }), null);
});

test("buildFrameStructure assembles grid, empty keys and durations sequences", () => {
  const form = defaultFrameStructureForm();
  form.mode = "grid";
  form.grid.columns = "4";
  form.grid.rows = "2";
  form.grid.cellW = "64";
  form.grid.cellH = "64";
  form.grid.originX = "2";
  form.grid.originY = "3";
  form.grid.gapX = "4";
  form.grid.gapY = "5";
  form.grid.order = "column_major";
  form.emptyKeys = "f07\nf03";
  form.sequences.push({
    name: " default ",
    frames: "f00, f01\nf02",
    timingMode: "frame_durations_ms",
    fps: "",
    durations: "100, 200 300",
    loop: true,
    pivotX: "12",
    pivotY: "13",
  });
  const built = buildFrameStructure(form);
  assert.deepEqual(built.issues, []);
  assert.deepEqual(built.spec, {
    mode: "grid",
    grid: {
      columns: 4,
      rows: 2,
      origin: [2, 3],
      cell: [64, 64],
      gap: [4, 5],
      order: "column_major",
    },
    empty_keys: ["f07", "f03"],
    sequences: [
      {
        name: "default",
        frames: ["f00", "f01", "f02"],
        frame_durations_ms: [100, 200, 300],
        loop: true,
        pivot: { x: 12, y: 13 },
      },
    ],
  });
});

test("grid form reports incomplete fields instead of fabricating numbers", () => {
  const form = defaultFrameStructureForm();
  form.mode = "grid";
  form.grid.columns = "4";
  form.grid.rows = "2";
  form.grid.cellW = "64";
  form.sequences.push({
    name: "default",
    frames: "f00",
    timingMode: "fps",
    fps: "",
    durations: "",
    loop: false,
    pivotX: "",
    pivotY: "",
  });
  const built = buildFrameStructure(form);
  assert.equal("grid" in built.spec, false);
  assert.equal(built.issues.some((issue) => issue.includes("网格参数")), true);
  assert.equal(built.issues.some((issue) => issue.includes("FPS")), true);
  assert.equal(built.spec.sequences?.[0]?.fps, undefined);
});

test("explicit frames assemble geometry fields and report inconsistent geometry text", () => {
  const frame = emptyFrameForm();
  frame.key = " body ";
  frame.source_file = "texture";
  frame.source_file_ordinal = "1";
  frame.x = "0";
  frame.y = "0";
  frame.width = "32";
  frame.height = "48";
  frame.rotated = true;
  frame.empty = true;
  frame.trimX = "2";
  frame.trimY = "3";
  frame.trimWidth = "32";
  frame.trimHeight = "48";
  frame.sourceWidth = "40";
  frame.sourceHeight = "50";
  frame.pivotX = "16";
  frame.pivotY = "24";
  const partial = emptyFrameForm();
  partial.key = "partial";
  partial.x = "1";
  partial.trimX = "1";
  partial.pivotX = "2";

  const form = defaultFrameStructureForm();
  form.mode = "explicit";
  form.frames = [frame, partial];
  form.sequences.push({
    name: "default",
    frames: "body",
    timingMode: "fps",
    fps: "12",
    durations: "",
    loop: false,
    pivotX: "",
    pivotY: "",
  });

  const built = buildFrameStructure(form);
  assert.equal(built.spec.mode, "explicit");
  assert.deepEqual(built.spec.frames?.[0], {
    key: "body",
    source_file: "texture",
    source_file_ordinal: 1,
    rect: { x: 0, y: 0, width: 32, height: 48 },
    rotated: true,
    empty: true,
    trim: { x: 2, y: 3, width: 32, height: 48 },
    source_size: { width: 40, height: 50 },
    pivot: { x: 16, y: 24 },
  });
  assert.deepEqual(built.spec.frames?.[1], { key: "partial" });
  assert.equal(built.spec.frames?.[0]?.source_file, "texture");
  assert.equal(built.issues.some((issue) => issue.includes("矩形")), true);
  assert.equal(built.issues.some((issue) => issue.includes("裁边")), true);
  assert.equal(built.issues.some((issue) => issue.includes("pivot")), true);
});

test("files mode omits an absent rect and keeps ordinal zero omitted", () => {
  const frame = emptyFrameForm();
  frame.key = "f00";
  frame.source_file = "texture";
  frame.source_file_ordinal = "0";
  const form = defaultFrameStructureForm();
  form.mode = "files";
  form.frames = [frame];
  form.sequences.push({
    name: "default",
    frames: "f00",
    timingMode: "fps",
    fps: "8",
    durations: "",
    loop: true,
    pivotX: "",
    pivotY: "",
  });
  const built = buildFrameStructure(form);
  assert.deepEqual(built.spec.frames?.[0], { key: "f00", source_file: "texture" });
  assert.equal(built.spec.mode, "files");
});

test("frames JSON formatting and parsing reject malformed input", () => {
  const frame = frameFormFromSpec({ key: "f00", rect: { x: 1, y: 2, width: 3, height: 4 } });
  assert.equal(frame.key, "f00");
  assert.equal(frame.source_file, "primary");
  assert.equal(frame.source_file_ordinal, "0");

  const text = formatFramesJson([{ key: "f00", rect: { x: 0, y: 0, width: 8, height: 8 } }]);
  const parsed = parseFramesJson(text);
  assert.equal(parsed.error, null);
  assert.deepEqual(parsed.frames, [{ key: "f00", rect: { x: 0, y: 0, width: 8, height: 8 } }]);
  assert.equal(parseFramesJson("{").error !== null, true);
  assert.equal(parseFramesJson("{}").error !== null, true);
  assert.equal(parseFramesJson("[1]").error !== null, true);
});

test("gridSlotKeys follows the contract's key width rule", () => {
  assert.deepEqual(gridSlotKeys(4, 2), ["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"]);
  const hundred = gridSlotKeys(100, 1);
  assert.equal(hundred[0], "f00");
  assert.equal(hundred[99], "f99");
  const hundredOne = gridSlotKeys(101, 1);
  assert.equal(hundredOne[0], "f000");
  assert.equal(hundredOne[100], "f100");
  assert.deepEqual(gridSlotKeys(0, 2), []);
});

test("playback timeline supports fps and per-frame durations", () => {
  const fpsSteps = playbackTimeline({ frames: ["f00", "f01", "f02"], fps: 10 });
  assert.equal(fpsSteps.length, 3);
  assert.equal(fpsSteps[0]?.start_ms, 0);
  assert.equal(fpsSteps[1]?.start_ms, 100);
  assert.equal(fpsSteps[2]?.start_ms, 200);
  assert.equal(timelineDurationMs(fpsSteps), 300);

  const durationSteps = playbackTimeline({
    frames: ["f00", "f01", "f00"],
    frame_durations_ms: [100, 200, 50],
  });
  assert.equal(durationSteps.length, 3);
  assert.equal(durationSteps[1]?.start_ms, 100);
  assert.equal(durationSteps[2]?.start_ms, 300);
  assert.equal(timelineDurationMs(durationSteps), 350);
  assert.deepEqual(
    durationSteps.map((step) => step.frame_key),
    ["f00", "f01", "f00"],
  );
  assert.deepEqual(playbackTimeline({ frames: ["f00"], fps: 0 }), []);
  assert.deepEqual(playbackTimeline({ frames: [] }), []);
});

test("playback cursor respects loop and reports finished at the end", () => {
  const steps = playbackTimeline({ frames: ["f00", "f01"], frame_durations_ms: [100, 100] });
  assert.equal(playbackCursorAt(steps, 0, false).step?.frame_key, "f00");
  assert.equal(playbackCursorAt(steps, 99.9, false).step?.frame_key, "f00");
  assert.equal(playbackCursorAt(steps, 100, false).step?.frame_key, "f01");
  assert.equal(playbackCursorAt(steps, 100, false).finished, false);
  const end = playbackCursorAt(steps, 200, false);
  assert.equal(end.step?.frame_key, "f01");
  assert.equal(end.finished, true);
  const looped = playbackCursorAt(steps, 250, true);
  assert.equal(looped.finished, false);
  assert.equal(looped.step?.frame_key, "f00");
  assert.equal(playbackCursorAt(steps, 350, true).step?.frame_key, "f01");
  assert.deepEqual(playbackCursorAt([], 100, true), { step: null, finished: true });
});
