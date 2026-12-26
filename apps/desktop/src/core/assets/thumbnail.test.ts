import assert from "node:assert/strict";
import { test } from "node:test";

import { previewContentCrop, thumbnailLoadMode } from "./thumbnail.ts";
import type { PreviewFrame, PreviewManifest } from "../types/index.ts";

function frame(index: number, x: number, y: number, width = 64, height = 64): PreviewFrame {
  return {
    index,
    label: index + 1,
    frame_key: `f${String(index).padStart(2, "0")}`,
    empty: false,
    source_rect: { x: 0, y: 0, width, height },
    preview_rect: { x, y, width, height },
    fingerprint: `fp_${index}`,
    pixel_sha256: "0".repeat(64),
  };
}

function manifest(width: number, height: number, frames: PreviewFrame[]): PreviewManifest {
  return {
    preview_id: "pv_test",
    kind: "contact_sheet",
    asset_id: "asset",
    version_id: "version",
    background: "checkerboard",
    width,
    height,
    processor: { id: "shiori-frame-preview", version: "1" },
    frames,
  };
}

test("single screenshot in a four-column sheet crops to its one cell", () => {
  // margin 8, columns 4, cell 512, gap 8, label 16.
  const sheet = manifest(2072, 544, [frame(0, 8, 24, 512, 512)]);
  assert.deepEqual(previewContentCrop(sheet), { x: 8, y: 8, width: 512, height: 528 });
});

test("full contact sheet keeps every row and excludes outer margins", () => {
  // 2 rows x 4 columns of 64px cells: width 296, height 184.
  const frames = [
    frame(0, 8, 24),
    frame(1, 80, 24),
    frame(2, 152, 24),
    frame(3, 224, 24),
    frame(4, 8, 112),
    frame(5, 80, 112),
    frame(6, 152, 112),
    frame(7, 224, 112),
  ];
  assert.deepEqual(previewContentCrop(manifest(296, 184, frames)), {
    x: 8,
    y: 8,
    width: 280,
    height: 168,
  });
});

test("partial last row crops trailing empty columns only when no frame uses them", () => {
  // 5 frames: trailing columns still sit inside the bounding box of row one.
  const frames = [
    frame(0, 8, 24),
    frame(1, 80, 24),
    frame(2, 152, 24),
    frame(3, 224, 24),
    frame(4, 8, 112),
  ];
  assert.deepEqual(previewContentCrop(manifest(296, 184, frames)), {
    x: 8,
    y: 8,
    width: 280,
    height: 168,
  });
});

test("thumbnail load mode keeps inline immediate and gates lazy refs on viewport", () => {
  const base = { hasInline: false, hasPreview: true, lazy: true, observerAvailable: true, activated: false };
  assert.equal(thumbnailLoadMode({ ...base, hasInline: true }), "inline");
  assert.equal(thumbnailLoadMode({ ...base, hasPreview: false }), "idle");
  assert.equal(thumbnailLoadMode(base), "observe");
  assert.equal(thumbnailLoadMode({ ...base, activated: true }), "load");
  // Non-lazy callers (e.g. detail views) keep loading immediately.
  assert.equal(thumbnailLoadMode({ ...base, lazy: false }), "load");
  // Without IntersectionObserver, lazy thumbnails also fall back to immediate loads.
  assert.equal(thumbnailLoadMode({ ...base, observerAvailable: false }), "load");
});

test("manifests without usable frame rectangles are not cropped", () => {
  assert.equal(previewContentCrop(manifest(296, 184, [])), null);
  assert.equal(previewContentCrop(manifest(0, 184, [frame(0, 8, 24)])), null);
  const zero = frame(0, 8, 24, 0, 0);
  assert.equal(previewContentCrop(manifest(296, 184, [zero])), null);
  const outside = frame(0, 400, 300);
  assert.equal(previewContentCrop(manifest(296, 184, [outside])), null);
});
