import assert from "node:assert/strict";
import { test } from "node:test";

import { api } from "../core/api.ts";
import type { PreviewReadResult } from "../core/types/index.ts";
import {
  loadPreview,
  loadPreviewImage,
  previewCacheKey,
  resetPreviewCache,
} from "./previews.ts";

function result(previewId: string, sha: string): PreviewReadResult {
  return {
    preview: {
      preview_id: previewId,
      kind: "contact_sheet",
      asset_id: "asset",
      version_id: "version",
      background: "checkerboard",
      width: 800,
      height: 400,
      processor: { id: "shiori-frame-preview", version: "1" },
      frames: [],
    },
    mime: "image/png",
    byte_length: 4,
    image_sha256: sha,
    data_base64: Buffer.from(sha.padEnd(4, "0")).toString("base64"),
  };
}

test("previewCacheKey separates thumbnail sizes from the full preview", () => {
  assert.equal(previewCacheKey("pv_a"), "pv_a:full");
  assert.equal(previewCacheKey("pv_a", undefined), "pv_a:full");
  assert.equal(previewCacheKey("pv_a", 256), "pv_a:256");
  assert.notEqual(previewCacheKey("pv_a", 256), previewCacheKey("pv_a", 128));
});

test("loadPreview forwards max_size and caches per preview size", async () => {
  const original = api.previewsRead;
  const calls: Array<[string, number | undefined]> = [];
  api.previewsRead = async (previewId: string, maxSize?: number) => {
    calls.push([previewId, maxSize]);
    return result(previewId, maxSize === undefined ? "full" : `s${maxSize}`);
  };
  try {
    resetPreviewCache();
    const [first, shared] = await Promise.all([
      loadPreview({ preview_id: "pv_a", max_size: 256 }),
      loadPreview({ preview_id: "pv_a", max_size: 256 }),
    ]);
    assert.deepEqual(calls, [["pv_a", 256]]);
    assert.equal(first.url, shared.url);
    assert.equal(first.manifest.preview_id, "pv_a");

    // Same size hits the cache without another Core call.
    const again = await loadPreview({ preview_id: "pv_a", max_size: 256 });
    assert.equal(again.url, first.url);
    assert.equal(calls.length, 1);

    // Full preview and other sizes are distinct cache entries.
    const full = await loadPreview({ preview_id: "pv_a" });
    assert.deepEqual(calls[1], ["pv_a", undefined]);
    assert.notEqual(full.url, first.url);

    const smallUrl = await loadPreviewImage({ preview_id: "pv_a", max_size: 128 });
    assert.deepEqual(calls[2], ["pv_a", 128]);
    assert.notEqual(smallUrl, first.url);
    assert.equal(calls.length, 3);
  } finally {
    api.previewsRead = original;
    resetPreviewCache();
  }
});
