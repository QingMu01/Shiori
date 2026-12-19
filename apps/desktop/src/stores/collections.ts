/** Cached collection list shared by the organize and collection views. */

import { reactive, watch } from "vue";

import { api } from "../core/api.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError, CollectionView } from "../core/types.ts";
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

export function loadCollections(force = false): Promise<void> {
  if (inFlight) return inFlight;
  if (collections.loaded && !force) return Promise.resolve();
  collections.loading = true;
  collections.error = null;
  inFlight = (async () => {
    try {
      const result = await api.collectionsList();
      collections.items = result.collections;
      collections.loaded = true;
    } catch (error) {
      collections.error = normalizeError(error);
    } finally {
      collections.loading = false;
      inFlight = null;
    }
  })();
  return inFlight;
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
