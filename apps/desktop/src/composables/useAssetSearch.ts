/** One paged `assets.search` query: params, cursor stack and result state. */

import { computed, ref, type ComputedRef, type Ref } from "vue";

import { api } from "../core/api.ts";
import type { ApiError, Params, SearchResult } from "../core/types/index.ts";
import { useLoader } from "./useLoader.ts";

export interface AssetSearch {
  result: Ref<SearchResult | null>;
  loading: Ref<boolean>;
  error: Ref<ApiError | null>;
  page: ComputedRef<number>;
  params: Ref<Params | null>;
  search: (params: Params) => Promise<void>;
  nextPage: () => Promise<void>;
  previousPage: () => Promise<void>;
  refresh: () => Promise<void>;
  clear: () => void;
}

const PREVIEW = { kind: "contact_sheet", background: "checkerboard", columns: 4, max_size: 256 };

export function useAssetSearch(): AssetSearch {
  const loader = useLoader();
  const result = ref<SearchResult | null>(null);
  const params = ref<Params | null>(null);
  const cursors = ref<string[]>([]);
  const page = computed(() => cursors.value.length + 1);

  async function run(cursor?: string): Promise<void> {
    if (!params.value) return;
    const request = cursor ? { ...params.value, cursor } : params.value;
    const outcome = await loader.run(() => api.assetsSearch(request));
    if (!outcome) return;
    result.value = outcome;
  }

  async function search(nextParams: Params): Promise<void> {
    params.value = { ...nextParams, preview: PREVIEW };
    cursors.value = [];
    await run();
  }

  async function nextPage(): Promise<void> {
    const cursor = result.value?.next_cursor;
    if (!cursor) return;
    cursors.value.push(cursor);
    await run(cursor);
  }

  async function previousPage(): Promise<void> {
    cursors.value.pop();
    await run(cursors.value[cursors.value.length - 1]);
  }

  /** Re-reads the page; a cursor invalidated by newer results restarts at page one. */
  async function refresh(): Promise<void> {
    if (!params.value) return;
    const cursor = cursors.value[cursors.value.length - 1];
    await run(cursor);
    if (cursor && loader.error.value?.details.reason === "invalid_cursor") {
      cursors.value = [];
      await run();
    }
  }

  function clear(): void {
    result.value = null;
    params.value = null;
    cursors.value = [];
  }

  return {
    result,
    loading: loader.loading,
    error: loader.error,
    page,
    params,
    search,
    nextPage,
    previousPage,
    refresh,
    clear,
  };
}

/** `assets.search` params for structured filters only (blank query omitted). */
export function structuredParams(filters: Params, query: string, limit: number): Params {
  const trimmed = query.trim();
  return {
    filters,
    limit,
    ...(trimmed ? { query: trimmed } : {}),
  };
}
