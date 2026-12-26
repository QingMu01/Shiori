import assert from "node:assert/strict";
import { test } from "node:test";

import {
  assetFactRows,
  frameGeometryText,
  gridSummaryText,
  sequenceTimingText,
} from "./assetFacts.ts";
import type { AssetView, FrameView, SequenceView, VersionView } from "../types/index.ts";

function frame(overrides: Partial<FrameView> = {}): FrameView {
  return {
    key: "f00",
    index: 0,
    source_file: "primary",
    rect: { x: 0, y: 0, width: 64, height: 64 },
    empty: false,
    ...overrides,
  };
}

function version(overrides: Partial<VersionView> = {}): VersionView {
  return {
    version_id: "018f4c2a-0000-7000-8000-000000000002",
    asset_id: "018f4c2a-0000-7000-8000-000000000001",
    version_number: 1,
    origin: "import",
    created_at: "2026-12-25T00:00:00Z",
    created_by: { kind: "human", principal_id: "local-admin" },
    file_refs: [
      {
        role: "primary",
        name: "sheet.png",
        mime: "image/png",
        blob_sha256: "0".repeat(64),
        size_bytes: 5347,
      },
    ],
    technical_facts: {
      mime: "image/png",
      size_bytes: 5347,
      sha256: "1".repeat(64),
      source_width: 256,
      source_height: 128,
      has_alpha_channel: true,
      total_pixel_count: 32768,
      transparent_pixel_count: 30402,
      is_fully_opaque: false,
    },
    frame_map: {
      mode: "grid",
      grid: {
        columns: 4,
        rows: 2,
        origin: [0, 0],
        cell: [64, 64],
        gap: [0, 0],
        order: "row_major",
      },
      frames: [frame()],
    },
    sequences: [
      { name: "default", frames: ["f00", "f01"], fps: 12, loop: false },
      { name: "alt", frames: ["f00", "f01"], frame_durations_ms: [100, 150], loop: true },
    ],
    default_sequence: "default",
    frame_structure_summary: {
      mode: "grid",
      slot_count: 8,
      empty_slot_count: 1,
      cell_width: 64,
      cell_height: 64,
      playback_frame_count: 7,
      fps: 12,
      loop: false,
      total_duration_ms: 583.3333333333334,
      default_sequence: "default",
    },
    ...overrides,
  };
}

function asset(overrides: Partial<AssetView> = {}, versionOverrides: Partial<VersionView> = {}): AssetView {
  return {
    asset_id: "018f4c2a-0000-7000-8000-000000000001",
    asset_class: "frame_sequence",
    lifecycle: { status: "active" },
    placement: { path: "/effects/burst" },
    current_version_id: "018f4c2a-0000-7000-8000-000000000002",
    selected_version_id: "018f4c2a-0000-7000-8000-000000000002",
    metadata_revision: 3,
    metadata: { revision: 3, fields: {} },
    version: version(versionOverrides),
    created_at: "2026-12-25T00:00:00Z",
    updated_at: "2026-12-25T01:00:00Z",
    ...overrides,
  };
}

test("sequence timing text distinguishes fps, per-frame durations and loop", () => {
  const fps: SequenceView = { name: "default", frames: ["f00", "f01"], fps: 12, loop: false };
  assert.equal(sequenceTimingText(fps), "2 帧 · 12 fps · 单次");
  const durations: SequenceView = {
    name: "alt",
    frames: ["f00", "f01"],
    frame_durations_ms: [100, 150],
    loop: true,
  };
  assert.equal(sequenceTimingText(durations), "2 帧 · 逐帧时长 250 ms · 循环");
});

test("grid summary text exposes cell geometry and order", () => {
  assert.equal(
    gridSummaryText(version()),
    "4 列 × 2 行 · 行优先 · 原点 (0, 0) · 单元格 (64, 64) · 间隙 (0, 0)",
  );
  assert.equal(
    gridSummaryText(version({ frame_map: { mode: "single", frames: [frame()] } })),
    null,
  );
});

test("asset facts surface structure, playback, transparency and placement", () => {
  const rows = assetFactRows(asset());
  const byLabel = new Map(rows.map((row) => [row.label, row.value]));
  assert.equal(byLabel.get("尺寸"), "256 × 128 px");
  assert.equal(byLabel.get("帧结构"), "规则网格 · 8 槽（含 1 空槽） · 单元格 64×64");
  assert.equal(byLabel.get("网格"), "4 列 × 2 行 · 行优先 · 原点 (0, 0) · 单元格 (64, 64) · 间隙 (0, 0)");
  assert.equal(byLabel.get("播放"), "7 帧 · 12 fps · 单次 · 共 583 ms · 序列 default");
  assert.match(byLabel.get("透明") ?? "", /含 Alpha · 透明像素 92\.8%（30,402 \/ 32,768）/);
  assert.equal(byLabel.get("源文件"), "sheet.png · image/png · 5.22 KiB");
  assert.equal(byLabel.get("位置"), "/effects/burst");
  assert.match(byLabel.get("版本") ?? "", /^v1 · import · 018f4c2a…$/);
  assert.equal(byLabel.get("修订"), "元数据修订 3 · 当前版本 018f4c2a…");
});

test("single image facts report no playback sequence", () => {
  const rows = assetFactRows(
    asset(
      { asset_class: "static_image" },
      {
        frame_map: { mode: "single", frames: [frame()] },
        sequences: [],
        default_sequence: undefined,
        frame_structure_summary: { mode: "single", slot_count: 1, empty_slot_count: 0 },
      },
    ),
  );
  const byLabel = new Map(rows.map((row) => [row.label, row.value]));
  assert.equal(byLabel.get("帧结构"), "单图 · 1 槽");
  assert.equal(byLabel.get("播放"), "无播放序列（静态图）");
  assert.equal(byLabel.has("网格"), false);
});

test("frame geometry text lists source, rotation, trim and empty markers", () => {
  assert.equal(frameGeometryText(frame()), "(0, 0) 64×64");
  assert.equal(
    frameGeometryText(
      frame({
        source_file: "files",
        source_file_ordinal: 2,
        rect: { x: 8, y: 16, width: 32, height: 48 },
        rotated: true,
        trim: { x: 1, y: 2, width: 30, height: 46 },
        source_size: { width: 40, height: 60 },
        pivot: { x: 10, y: 20 },
        empty: true,
      }),
    ),
    "(8, 16) 32×48 · files#2 · 旋转 90° · 裁边 (1, 2 30×46) · 源尺寸 40×60 · pivot (10, 20) · 空帧",
  );
});
