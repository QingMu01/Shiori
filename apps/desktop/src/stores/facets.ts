/**
 * Cached `tags`/`series`/`category` facets for the active library's asset list.
 * Facets come from a Core snapshot, so callers share one request per library
 * and event generation and only refetch when that library's asset or
 * collection events advance. Other libraries' cached entries stay intact when
 * the active library switches.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import {
  facetsCacheIsFresh,
  libraryFacetsParams,
  mergeFacetFields,
  type FacetCacheEntry,
  type FacetCacheStamp,
} from "../core/facets.ts";
import { getActiveLibraryId, normalizeError } from "../core/transport.ts";
import type { ApiError, FacetField } from "../core/types/index.ts";
import { libraryContextKey } from "../core/workspace.ts";
import { events } from "./events.ts";

interface FacetsState {
  fields: FacetField[] | null;
  loading: boolean;
  error: ApiError | null;
}

interface LibraryFacetsEntry extends FacetsState {
  stamp: FacetCacheStamp | null;
}

interface InFlightEntry {
  stamp: FacetCacheStamp;
  promise: Promise<void>;
}

export const facets = reactive<FacetsState>({
  fields: null,
  loading: false,
  error: null,
});

const entries = new Map<string, LibraryFacetsEntry>();
const inFlight = new Map<string, InFlightEntry>();
const sequences = new Map<string, number>();
let activeLibrary: string | null = getActiveLibraryId();
let activeKey = libraryContextKey(activeLibrary);

function sameStamp(left: FacetCacheStamp, right: FacetCacheStamp): boolean {
  return left.assets === right.assets && left.collections === right.collections;
}

function syncActive(): void {
  const entry = entries.get(activeKey);
  facets.fields = entry?.fields ?? null;
  facets.loading = entry?.loading ?? false;
  facets.error = entry?.error ?? null;
}

/** Switches the cached facet view to another library without clearing others. */
export function activateFacetsLibrary(libraryId?: string | null): void {
  activeLibrary = libraryId !== undefined ? libraryId : getActiveLibraryId();
  activeKey = libraryContextKey(activeLibrary);
  syncActive();
}

/**
 * Drops library-scoped facet cache. Without an argument everything is cleared
 * (used by tests); with a library id only that library's entry is removed.
 */
export function resetFacets(libraryId?: string | null): void {
  if (libraryId === undefined) {
    entries.clear();
    inFlight.clear();
    sequences.clear();
    facets.fields = null;
    facets.loading = false;
    facets.error = null;
    return;
  }
  const key = libraryContextKey(libraryId);
  sequences.set(key, (sequences.get(key) ?? 0) + 1);
  entries.delete(key);
  inFlight.delete(key);
  if (key === activeKey) {
    facets.fields = null;
    facets.loading = false;
    facets.error = null;
  }
}

export function loadFacets(force = false, libraryId?: string | null): Promise<void> {
  const targetLibrary = libraryId !== undefined ? libraryId : activeLibrary;
  const key = libraryContextKey(targetLibrary);
  const stamp: FacetCacheStamp = { assets: events.assets, collections: events.collections };
  const entry = entries.get(key);
  const cache: FacetCacheEntry | null =
    entry?.stamp && entry.fields ? { stamp: entry.stamp, fields: entry.fields } : null;
  if (!force && facetsCacheIsFresh(cache, stamp)) {
    if (key === activeKey) syncActive();
    return Promise.resolve();
  }
  const running = inFlight.get(key);
  if (!force && running) {
    if (sameStamp(running.stamp, stamp)) return running.promise;
    // A newer event generation arrived while the previous request was still
    // running. Wait for it to settle, then fetch for the latest stamp instead
    // of reusing the stale in-flight promise.
    return running.promise.then(() => loadFacets(false, targetLibrary));
  }
  const current = (sequences.get(key) ?? 0) + 1;
  sequences.set(key, current);
  const previous = entries.get(key);
  entries.set(key, {
    fields: previous?.fields ?? null,
    stamp: previous?.stamp ?? null,
    loading: true,
    error: null,
  });
  if (key === activeKey) {
    facets.loading = true;
    facets.error = null;
  }
  const requestStamp = stamp;
  const token: InFlightEntry = { stamp: requestStamp, promise: Promise.resolve() };
  const run = (async () => {
    try {
      const result = await api.facetsList(libraryFacetsParams(), targetLibrary ?? undefined);
      if (sequences.get(key) !== current) return;
      const latest = entries.get(key);
      const fields = mergeFacetFields(latest?.fields ?? null, result.fields);
      entries.set(key, { fields, stamp: requestStamp, loading: false, error: null });
      if (key === activeKey) syncActive();
    } catch (error) {
      if (sequences.get(key) !== current) return;
      const latest = entries.get(key);
      const apiError = normalizeError(error);
      entries.set(key, {
        fields: latest?.fields ?? null,
        stamp: latest?.stamp ?? null,
        loading: false,
        error: apiError,
      });
      if (key === activeKey) {
        facets.loading = false;
        facets.error = apiError;
      }
    } finally {
      if (sequences.get(key) === current) inFlight.delete(key);
    }
  })();
  token.promise = run;
  inFlight.set(key, token);
  return run;
}
