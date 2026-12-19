/**
 * Preview image cache. Previews are derived data keyed by `preview_id` (which
 * Core derives from the cache key), so identical references can be reused
 * freely; failures are returned to the caller and not cached.
 */

import { api } from "../core/api.ts";
import type { InlinePreview, PreviewRef } from "../core/types.ts";

const MAX_ENTRIES = 300;

const cache = new Map<string, string>();
const pending = new Map<string, Promise<string>>();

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

/** Resolve an inline preview from a search card without a round trip. */
export function inlineDataUrl(inline: InlinePreview): string {
  return dataUrl(inline.mime, inline.data_base64);
}

/** Load a committed preview by reference; concurrent requests share one call. */
export function loadPreviewImage(ref: Pick<PreviewRef, "preview_id">): Promise<string> {
  const cached = cache.get(ref.preview_id);
  if (cached) return Promise.resolve(cached);
  const running = pending.get(ref.preview_id);
  if (running) return running;
  const task = (async () => {
    await acquire();
    try {
      const result = await api.previewsRead(ref.preview_id);
      const url = dataUrl(result.mime, result.data_base64);
      cache.set(ref.preview_id, url);
      evict();
      return url;
    } finally {
      pending.delete(ref.preview_id);
      release();
    }
  })();
  pending.set(ref.preview_id, task);
  return task;
}
