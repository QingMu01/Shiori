/** Cached collection list shared by the organize and collection views. */

import { reactive, watch } from "vue";

import { api } from "../core/api.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError, CollectionView } from "../core/types/index.ts";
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

let inFlight: Promise<void> | null = null;
let sequence = 0;

/** Drops library-scoped data when the window switches to another library. */
export function resetCollections(): void {
  sequence += 1;
  inFlight = null;
  collections.items = [];
  collections.loading = false;
  collections.loaded = false;
  collections.error = null;
}

export function loadCollections(force = false): Promise<void> {
  if (!force && inFlight) return inFlight;
  if (!force && collections.loaded) return Promise.resolve();
  const current = ++sequence;
  collections.loading = true;
  collections.error = null;
  const run = (async () => {
    try {
      const result = await api.collectionsList();
      if (current !== sequence) return;
      collections.items = result.collections;
      collections.loaded = true;
    } catch (error) {
      if (current !== sequence) return;
      collections.error = normalizeError(error);
      if (force) {
        collections.items = [];
        collections.loaded = false;
      }
    } finally {
      if (current === sequence) {
        collections.loading = false;
        inFlight = null;
      }
    }
  })();
  inFlight = run;
  return run;
}

export function collectionName(collectionId: string): string {
  return collections.items.find((item) => item.collection_id === collectionId)?.name ?? collectionId;
}

// Collection membership and asset lifecycle events both change the cached list.
watch(
  () => events.collections,
  () => {
    if (collections.loaded) void loadCollections(true);
  },
);
