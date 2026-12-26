import assert from "node:assert/strict";
import { test } from "node:test";

import { playbackCursorAt, playbackTimeline } from "./frameStructure.ts";
import {
  playbackProgress,
  resolveStageFrame,
  stageCropForFrame,
  stageDisplayScale,
  stageDisplaySize,
  stageSceneForPosition,
} from "./playbackStage.ts";
import type { PreviewFrame, PreviewKind, PreviewManifest } from "../types/index.ts";

function frame(index: number, key: string, x: number, empty = false): PreviewFrame {
  return {
    index,
    label: index + 1,
    frame_key: key,
    empty,
    time_ms: index * (1000 / 12),
    source_rect: { x: 0, y: 0, width: 64, height: 64 },
    preview_rect: { x, y: 24, width: 64, height: 64 },
    fingerprint: `fp-${key}`,
    pixel_sha256: `sha-${key}`,
  };
}

function manifest(kind: PreviewKind, frames: PreviewFrame[]): PreviewManifest {
  const width = Math.max(...frames.map((item) => item.preview_rect.x + item.preview_rect.width), 0) + 8;
  const height = Math.max(...frames.map((item) => item.preview_rect.y + item.preview_rect.height), 0) + 8;
  return {
    preview_id: `pv-${kind}`,
    kind,
    asset_id: "draft:one",
    version_id: "draft",
    sequence: kind === "filmstrip" ? "default" : undefined,
    background: "checkerboard",
    width,
    height,
    processor: { id: "shiori-frame-preview", version: "1" },
    frames,
  };
}

function draftPreviews(): PreviewManifest[] {
  const keys = ["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"];
  const slots = keys.map((key, index) => frame(index, key, 8 + index * 72, index === 7));
  const playback = keys.slice(0, 7).map((key, index) => frame(index, key, 8 + index * 72));
  return [manifest("slot_overlay", slots), manifest("filmstrip", playback)];
}

test("stageCropForFrame clips preview_rect to the preview image without moving pixels", () => {
  const crop = stageCropForFrame(
    { width: 512, height: 96 },
    { preview_rect: { x: 80, y: 24, width: 64, height: 64 }, empty: false },
  );
  assert.deepEqual(crop, {
    source: { x: 80, y: 24, width: 64, height: 64 },
    width: 64,
    height: 64,
    empty: false,
  });

  const empty = stageCropForFrame(
    { width: 512, height: 96 },
    { preview_rect: { x: 296, y: 24, width: 64, height: 64 }, empty: true },
  );
  assert.equal(empty?.empty, true);
  assert.deepEqual(empty?.source, { x: 296, y: 24, width: 64, height: 64 });

  const clipped = stageCropForFrame(
    { width: 100, height: 50 },
    { preview_rect: { x: -4, y: 40, width: 20, height: 20 }, empty: false },
  );
  assert.deepEqual(clipped?.source, { x: 0, y: 40, width: 16, height: 10 });

  assert.equal(
    stageCropForFrame(
      { width: 100, height: 50 },
      { preview_rect: { x: 120, y: 0, width: 10, height: 10 }, empty: false },
    ),
    null,
  );
  assert.equal(
    stageCropForFrame(
      { width: 100, height: 50 },
      { preview_rect: { x: 0, y: 0, width: 0, height: 10 }, empty: false },
    ),
    null,
  );
  assert.equal(
    stageCropForFrame(
      { width: 100, height: 50 },
      { preview_rect: { x: Number.NaN, y: 0, width: 10, height: 10 }, empty: false },
    ),
    null,
  );
});

test("stageSceneForPosition follows playback order and falls back to slot overlay", () => {
  const previews = draftPreviews();
  const atStart = stageSceneForPosition(previews, 0, "f00");
  assert.equal(atStart?.preview.kind, "filmstrip");
  assert.equal(atStart?.frame.frame_key, "f00");

  const mid = stageSceneForPosition(previews, 6, "f06");
  assert.equal(mid?.frame.frame_key, "f06");
  assert.equal(mid?.frame.preview_rect.x, 8 + 6 * 72);

  const repeated = stageSceneForPosition(
    [manifest("filmstrip", [frame(0, "f00", 8), frame(1, "f00", 80)])],
    1,
    "f00",
  );
  assert.equal(repeated?.frame.index, 1);
  assert.equal(repeated?.frame.preview_rect.x, 80);

  const fallback = stageSceneForPosition(previews, null, "f04");
  assert.equal(fallback?.preview.kind, "slot_overlay");
  assert.equal(fallback?.frame.frame_key, "f04");

  const single = stageSceneForPosition([manifest("frame", [frame(0, "f00", 8)])], null, "f00");
  assert.equal(single?.preview.kind, "frame");
  assert.equal(single?.frame.frame_key, "f00");

  assert.equal(stageSceneForPosition(previews, 99, "missing"), null);
});

test("resolveStageFrame maps start, middle and end playback positions to distinct crops", () => {
  const previews = draftPreviews();
  const steps = playbackTimeline({
    frames: ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
    fps: 12,
  });
  const total = steps[steps.length - 1]!.start_ms + steps[steps.length - 1]!.duration_ms;

  const start = playbackCursorAt(steps, 0, false);
  const middle = playbackCursorAt(steps, 260, false);
  const end = playbackCursorAt(steps, total, false);
  const looped = playbackCursorAt(steps, total + 10, true);

  const startFrame = resolveStageFrame(previews, start.step?.position, start.step?.frame_key);
  const middleFrame = resolveStageFrame(previews, middle.step?.position, middle.step?.frame_key);
  const endFrame = resolveStageFrame(previews, end.step?.position, end.step?.frame_key);
  const loopFrame = resolveStageFrame(previews, looped.step?.position, looped.step?.frame_key);

  assert.equal(startFrame?.scene.frame.frame_key, "f00");
  assert.equal(middleFrame?.scene.frame.frame_key, "f03");
  assert.equal(endFrame?.scene.frame.frame_key, "f06");
  assert.equal(end.finished, true);
  assert.equal(loopFrame?.scene.frame.frame_key, "f00");

  const xs = new Set([
    startFrame?.crop.source.x,
    middleFrame?.crop.source.x,
    endFrame?.crop.source.x,
  ]);
  assert.equal(xs.size, 3);
  assert.equal(startFrame?.crop.source.width, 64);
  assert.equal(middleFrame?.crop.source.height, 64);
});

test("stage display scaling preserves aspect ratio with one scale per manifest", () => {
  const frames = [frame(0, "f00", 8), frame(1, "f01", 80)];
  const scale = stageDisplayScale(frames, 280, 240);
  assert.equal(scale, 3.75);
  const square = stageDisplaySize({ width: 64, height: 64 }, scale);
  assert.equal(square.width, 240);
  assert.equal(square.height, 240);

  const wideScale = stageDisplayScale(
    [{ preview_rect: { x: 0, y: 0, width: 512, height: 64 } }],
    280,
    240,
  );
  const wide = stageDisplaySize({ width: 512, height: 64 }, wideScale);
  assert.equal(wide.width, 280);
  assert.equal(wide.height, 35);
  assert.equal(wide.width / wide.height, 512 / 64);

  assert.equal(stageDisplayScale([], 280, 240), 1);
  assert.equal(stageDisplayScale(frames, 0, 240), 1);
  assert.deepEqual(stageDisplaySize({ width: 10, height: 20 }, Number.NaN), {
    width: 10,
    height: 20,
  });
});

test("playbackProgress wraps only for looping sequences and ignores invalid totals", () => {
  assert.equal(playbackProgress(0, 583, false), 0);
  assert.equal(playbackProgress(291.5, 583, false), 0.5);
  assert.equal(playbackProgress(1000, 583, false), 1);
  assert.equal(playbackProgress(583 + 100, 583, true), 100 / 583);
  assert.equal(playbackProgress(-5, 583, false), 0);
  assert.equal(playbackProgress(100, 0, false), 0);
  assert.equal(playbackProgress(Number.NaN, 583, false), 0);
});
