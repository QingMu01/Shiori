/**
 * Pure helpers for the library asset-list facets (`tags`, `series` and
 * `category`).
 *
 * The list only needs these fields, so they are requested in one
 * `facets.list` call and cached by the event generations that can invalidate
 * them (asset and collection changes).
 */

import type { FacetField } from "./types/index.ts";

export const LIBRARY_FACET_FIELDS = ["tags", "series", "category"] as const;

export interface FacetCacheStamp {
  assets: number;
  collections: number;
}

export interface FacetCacheEntry {
  stamp: FacetCacheStamp;
  fields: FacetField[];
}

/** Request params that fetch every facet field the asset list renders. */
export function libraryFacetsParams(): { fields: string[] } {
  return { fields: [...LIBRARY_FACET_FIELDS] };
}

/** True when the cached fields still match the event generations that own them. */
export function facetsCacheIsFresh(
  entry: FacetCacheEntry | null | undefined,
  stamp: FacetCacheStamp,
): boolean {
  if (!entry) return false;
  return entry.stamp.assets === stamp.assets && entry.stamp.collections === stamp.collections;
}

/**
 * Replaces the incoming fields while keeping any unrelated cached fields, so a
 * partial response never drops another field's values.
 */
export function mergeFacetFields(
  current: readonly FacetField[] | null | undefined,
  incoming: readonly FacetField[],
): FacetField[] {
  const names = new Set(incoming.map((field) => field.name));
  const kept = (current ?? []).filter((field) => !names.has(field.name));
  return [...kept, ...incoming];
}
