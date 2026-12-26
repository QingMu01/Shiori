/** Tracks one in-flight load so views can show loading/error states uniformly. */

import { ref, type Ref } from "vue";

import { normalizeError } from "../core/transport.ts";
import type { ApiError } from "../core/types/index.ts";

export interface Loader {
  loading: Ref<boolean>;
  error: Ref<ApiError | null>;
  /**
   * Runs `task`. Results of a run that was superseded by a newer one are
   * dropped (`undefined`) so stale responses never overwrite fresh state.
   */
  run: <T>(task: () => Promise<T>) => Promise<T | undefined>;
}

export function useLoader(): Loader {
  const loading = ref(false);
  const error = ref<ApiError | null>(null);
  let sequence = 0;

  async function run<T>(task: () => Promise<T>): Promise<T | undefined> {
    const current = ++sequence;
    loading.value = true;
    error.value = null;
    try {
      const value = await task();
      return current === sequence ? value : undefined;
    } catch (caught) {
      const apiError = normalizeError(caught);
      if (current === sequence) error.value = apiError;
      return undefined;
    } finally {
      if (current === sequence) loading.value = false;
    }
  }

  return { loading, error, run };
}
