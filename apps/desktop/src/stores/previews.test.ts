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

test("previewCacheKey separates thumbnail sizes and libraries", () => {
  assert.equal(previewCacheKey("pv_a"), "default:pv_a:full");
  assert.equal(previewCacheKey("pv_a", undefined), "default:pv_a:full");
  assert.equal(previewCacheKey("pv_a", 256), "default:pv_a:256");
  assert.notEqual(previewCacheKey("pv_a", 256), previewCacheKey("pv_a", 128));
  assert.equal(previewCacheKey("pv_a", 256, "lib-a"), "lib-a:pv_a:256");
  assert.notEqual(
    previewCacheKey("pv_a", 256, "lib-a"),
    previewCacheKey("pv_a", 256, "lib-b"),
  );
});

test("loadPreview forwards max_size and library id and caches per size/library", async () => {
  const original = api.previewsRead;
  const calls: Array<[string, number | undefined, string | undefined]> = [];
  api.previewsRead = async (previewId: string, maxSize?: number, libraryId?: string) => {
    calls.push([previewId, maxSize, libraryId]);
    return result(previewId, maxSize === undefined ? "full" : `s${maxSize}`);
  };
  try {
    resetPreviewCache();
    const [first, shared] = await Promise.all([
      loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-a"),
      loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-a"),
    ]);
    assert.deepEqual(calls, [["pv_a", 256, "lib-a"]]);
    assert.equal(first.url, shared.url);
    assert.equal(first.manifest.preview_id, "pv_a");

    // Same size and library hits the cache without another Core call.
    const again = await loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-a");
    assert.equal(again.url, first.url);
    assert.equal(calls.length, 1);

    // Another library does not share the cached image.
    await loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-b");
    assert.deepEqual(calls[1], ["pv_a", 256, "lib-b"]);

    // Full preview and other sizes are distinct cache entries.
    const full = await loadPreview({ preview_id: "pv_a" }, "lib-a");
    assert.deepEqual(calls[2], ["pv_a", undefined, "lib-a"]);
    assert.notEqual(full.url, first.url);

    const smallUrl = await loadPreviewImage({ preview_id: "pv_a", max_size: 128 }, "lib-a");
    assert.deepEqual(calls[3], ["pv_a", 128, "lib-a"]);
    assert.notEqual(smallUrl, first.url);
    assert.equal(calls.length, 4);

    // Resetting one library keeps the other library's cache intact.
    resetPreviewCache("lib-a");
    await loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-b");
    assert.equal(calls.length, 4);
    await loadPreview({ preview_id: "pv_a", max_size: 256 }, "lib-a");
    assert.equal(calls.length, 5);
  } finally {
    api.previewsRead = original;
    resetPreviewCache();
  }
});
