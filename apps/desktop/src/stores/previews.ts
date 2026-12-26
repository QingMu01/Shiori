/**
 * Preview image cache. Previews are derived data keyed by `preview_id` (which
 * Core derives from the cache key), so identical references can be reused
 * freely; failures are returned to the caller and not cached. Thumbnail
 * variants (`max_size`) get their own cache entry because the manifest is
 * identical but the PNG bytes differ.
 */

import { api } from "../core/api.ts";
import type { InlinePreview, PreviewManifest, PreviewRef } from "../core/types/index.ts";

const MAX_ENTRIES = 300;

export interface PreviewImage {
  url: string;
  manifest: PreviewManifest;
}

const cache = new Map<string, PreviewImage>();
const pending = new Map<string, Promise<PreviewImage>>();

/** Cache key for a preview and its optional thumbnail size cap. */
export function previewCacheKey(previewId: string, maxSize?: number): string {
  return `${previewId}:${maxSize ?? "full"}`;
}

/** Clears cached preview images (used by tests). */
export function resetPreviewCache(): void {
  cache.clear();
  pending.clear();
}

function dataUrl(mime: string, base64: string): string {
  return `data:${mime};base64,${base64}`;
}

function evict(): void {
  if (cache.size <= MAX_ENTRIES) return;
  // Map preserves insertion order, so the first keys are the oldest.
  const excess = cache.size - MAX_ENTRIES;
  let removed = 0;
  for (const key of cache.keys()) {
    if (removed >= excess) break;
    cache.delete(key);
    removed += 1;
  }
}

// Each preview is one socket round trip (and may render a PNG on demand), so a
// result grid must not fire dozens of them at once.
const CONCURRENCY = 4;
let active = 0;
const waiters: Array<() => void> = [];

async function acquire(): Promise<void> {
  if (active >= CONCURRENCY) {
    await new Promise<void>((resolve) => waiters.push(resolve));
  }
  active += 1;
}

function release(): void {
  active -= 1;
  waiters.shift()?.();
}

/** Resolve an inline preview without a round trip. */
export function inlinePreviewImage(inline: InlinePreview): PreviewImage {
  return { url: dataUrl(inline.mime, inline.data_base64), manifest: inline.preview };
}

/** Load a committed preview by reference; concurrent requests share one call. */
export function loadPreview(
  ref: Pick<PreviewRef, "preview_id" | "max_size">,
): Promise<PreviewImage> {
  const key = previewCacheKey(ref.preview_id, ref.max_size);
  const cached = cache.get(key);
  if (cached) return Promise.resolve(cached);
  const running = pending.get(key);
  if (running) return running;
  const task = (async () => {
    await acquire();
    try {
      const result = await api.previewsRead(ref.preview_id, ref.max_size);
      const entry: PreviewImage = {
        url: dataUrl(result.mime, result.data_base64),
        manifest: result.preview,
      };
      cache.set(key, entry);
      evict();
      return entry;
    } finally {
      pending.delete(key);
      release();
    }
  })();
  pending.set(key, task);
  return task;
}

/** Resolve only the image data URL when the manifest is not needed. */
export function loadPreviewImage(
  ref: Pick<PreviewRef, "preview_id" | "max_size">,
): Promise<string> {
  return loadPreview(ref).then((entry) => entry.url);
}
