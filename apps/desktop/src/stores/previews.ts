/**
 * Preview image cache. Previews are derived data keyed by `preview_id` (which
 * Core derives from the cache key), so identical references can be reused
 * freely; failures are returned to the caller and not cached. Thumbnail
 * variants (`max_size`) get their own cache entry because the manifest is
 * identical but the PNG bytes differ. Entries are also namespaced by library so
 * two libraries never share preview bytes.
 */

import { api } from "../core/api.ts";
import { getActiveLibraryId } from "../core/transport.ts";
import type { InlinePreview, PreviewManifest, PreviewRef } from "../core/types/index.ts";
import { libraryContextKey } from "../core/workspace.ts";

const MAX_ENTRIES = 300;

export interface PreviewImage {
  url: string;
  manifest: PreviewManifest;
}

const cache = new Map<string, PreviewImage>();
const pending = new Map<string, Promise<PreviewImage>>();
const prefixes = new Set<string>();

/** Cache key for a preview, its optional thumbnail size cap and its library. */
export function previewCacheKey(previewId: string, maxSize?: number, libraryId?: string | null): string {
  const key = libraryContextKey(libraryId !== undefined ? libraryId : getActiveLibraryId());
  prefixes.add(key);
  return `${key}:${previewId}:${maxSize ?? "full"}`;
}

/** Clears cached preview images; with a library id only that namespace. */
export function resetPreviewCache(libraryId?: string | null): void {
  if (libraryId === undefined) {
    cache.clear();
    pending.clear();
    prefixes.clear();
    return;
  }
  const key = libraryContextKey(libraryId);
  const prefix = `${key}:`;
  for (const entry of [...cache.keys()]) {
    if (entry.startsWith(prefix)) cache.delete(entry);
  }
  for (const entry of [...pending.keys()]) {
    if (entry.startsWith(prefix)) pending.delete(entry);
  }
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
  libraryId?: string | null,
): Promise<PreviewImage> {
  const targetLibrary = libraryId !== undefined ? libraryId : getActiveLibraryId();
  const key = previewCacheKey(ref.preview_id, ref.max_size, targetLibrary);
  const cached = cache.get(key);
  if (cached) return Promise.resolve(cached);
  const running = pending.get(key);
  if (running) return running;
  const task = (async () => {
    await acquire();
    try {
      const result = await api.previewsRead(
        ref.preview_id,
        ref.max_size,
        targetLibrary ?? undefined,
      );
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
  libraryId?: string | null,
): Promise<string> {
  return loadPreview(ref, libraryId).then((entry) => entry.url);
}
