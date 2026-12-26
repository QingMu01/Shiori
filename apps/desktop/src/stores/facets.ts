/**
 * Cached `tags`/`series`/`category` facets for the library asset list. The facets come
 * from a Core snapshot, so callers share one request per event generation and
 * only refetch when asset or collection events advance.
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
import { normalizeError } from "../core/transport.ts";
import type { ApiError, FacetField } from "../core/types/index.ts";
import { events } from "./events.ts";

interface FacetsState {
  fields: FacetField[] | null;
  loading: boolean;
  error: ApiError | null;
}

export const facets = reactive<FacetsState>({
  fields: null,
  loading: false,
  error: null,
});

let cachedStamp: FacetCacheStamp | null = null;
let inFlight: Promise<void> | null = null;
let inFlightStamp: FacetCacheStamp | null = null;
let sequence = 0;

function sameStamp(left: FacetCacheStamp, right: FacetCacheStamp): boolean {
  return left.assets === right.assets && left.collections === right.collections;
}

/** Drops library-scoped data when the window switches to another library. */
export function resetFacets(): void {
  sequence += 1;
  inFlight = null;
  inFlightStamp = null;
  cachedStamp = null;
  facets.fields = null;
  facets.loading = false;
  facets.error = null;
}

export function loadFacets(force = false): Promise<void> {
  const stamp: FacetCacheStamp = { assets: events.assets, collections: events.collections };
  const cache: FacetCacheEntry | null =
    cachedStamp && facets.fields ? { stamp: cachedStamp, fields: facets.fields } : null;
  if (!force && facetsCacheIsFresh(cache, stamp)) return Promise.resolve();
  if (!force && inFlight) {
    if (inFlightStamp && sameStamp(inFlightStamp, stamp)) return inFlight;
    // A newer event generation arrived while the previous request was still
    // running. Wait for it to settle, then fetch for the latest stamp instead
    // of reusing the stale in-flight promise.
    return inFlight.then(() => loadFacets());
  }
  const current = ++sequence;
  facets.loading = true;
  facets.error = null;
  const requestStamp = stamp;
  const run = (async () => {
    try {
      const result = await api.facetsList(libraryFacetsParams());
      if (current !== sequence) return;
      facets.fields = mergeFacetFields(facets.fields, result.fields);
      cachedStamp = requestStamp;
    } catch (error) {
      if (current !== sequence) return;
      facets.error = normalizeError(error);
    } finally {
      if (current === sequence) {
        facets.loading = false;
        inFlight = null;
        inFlightStamp = null;
      }
    }
  })();
  inFlight = run;
  inFlightStamp = requestStamp;
  return run;
}
