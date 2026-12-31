/**
 * Cached collection list shared by the organize and collection views. Entries
 * are cached per library so switching libraries never drops or leaks another
 * library's collections.
 */

import { reactive, watch } from "vue";

import { api } from "../core/api.ts";
import { getActiveLibraryId, normalizeError } from "../core/transport.ts";
import type { ApiError, CollectionView } from "../core/types/index.ts";
import { libraryContextKey } from "../core/workspace.ts";
import { events } from "./events.ts";

interface CollectionsState {
  items: CollectionView[];
  loading: boolean;
  loaded: boolean;
  error: ApiError | null;
}

export const collections = reactive<CollectionsState>({
  items: [],
  loading: false,
  loaded: false,
  error: null,
});

const entries = new Map<string, CollectionsState>();
const inFlight = new Map<string, Promise<void>>();
const sequences = new Map<string, number>();
let activeKey = libraryContextKey(getActiveLibraryId());
let activeLibrary: string | null = getActiveLibraryId();

function syncActive(): void {
  const entry = entries.get(activeKey);
  collections.items = entry?.items ?? [];
  collections.loading = entry?.loading ?? false;
  collections.loaded = entry?.loaded ?? false;
  collections.error = entry?.error ?? null;
}

/** Switches the visible collection cache to another library. */
export function activateCollectionsLibrary(libraryId?: string | null): void {
  activeLibrary = libraryId !== undefined ? libraryId : getActiveLibraryId();
  activeKey = libraryContextKey(activeLibrary);
  syncActive();
}

/** Drops library-scoped collection cache (all entries without an argument). */
export function resetCollections(libraryId?: string | null): void {
  if (libraryId === undefined) {
    entries.clear();
    inFlight.clear();
    sequences.clear();
    collections.items = [];
    collections.loading = false;
    collections.loaded = false;
    collections.error = null;
    return;
  }
  const key = libraryContextKey(libraryId);
  sequences.set(key, (sequences.get(key) ?? 0) + 1);
  entries.delete(key);
  inFlight.delete(key);
  if (key === activeKey) syncActive();
}

export function loadCollections(force = false, libraryId?: string | null): Promise<void> {
  const targetLibrary = libraryId !== undefined ? libraryId : activeLibrary;
  const key = libraryContextKey(targetLibrary);
  if (!force && inFlight.has(key)) return inFlight.get(key)!;
  const existing = entries.get(key);
  if (!force && existing?.loaded) {
    if (key === activeKey) syncActive();
    return Promise.resolve();
  }
  const current = (sequences.get(key) ?? 0) + 1;
  sequences.set(key, current);
  const base = entries.get(key) ?? { items: [], loading: false, loaded: false, error: null };
  entries.set(key, { ...base, loading: true, error: null });
  if (key === activeKey) {
    collections.loading = true;
    collections.error = null;
  }
  const run = (async () => {
    try {
      const result = await api.collectionsList({}, targetLibrary ?? undefined);
      if (sequences.get(key) !== current) return;
      entries.set(key, {
        items: result.collections,
        loading: false,
        loaded: true,
        error: null,
      });
      if (key === activeKey) syncActive();
    } catch (error) {
      if (sequences.get(key) !== current) return;
      const apiError = normalizeError(error);
      const latest = entries.get(key) ?? base;
      entries.set(key, {
        items: force ? [] : latest.items,
        loaded: force ? false : latest.loaded,
        loading: false,
        error: apiError,
      });
      if (key === activeKey) syncActive();
    } finally {
      if (sequences.get(key) === current) inFlight.delete(key);
    }
  })();
  inFlight.set(key, run);
  return run;
}

export function collectionName(collectionId: string): string {
  return collections.items.find((item) => item.collection_id === collectionId)?.name ?? collectionId;
}

// Collection membership and asset lifecycle events both change the cached list.
watch(
  () => events.collections,
  () => {
    if (entries.get(activeKey)?.loaded) void loadCollections(true, activeLibrary ?? undefined);
  },
);
