/**
 * Shared read model for registered output roots. Only the admin channel can
 * list them; data sessions only ever receive opaque root IDs from Core.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import { normalizeError } from "../core/transport.ts";
import type { ApiError, OutputRootInfo } from "../core/types.ts";

export interface OutputRootsState {
  items: OutputRootInfo[];
  loading: boolean;
  loaded: boolean;
  error: ApiError | null;
}

export const outputRoots = reactive<OutputRootsState>({
  items: [],
  loading: false,
  loaded: false,
  error: null,
});

let sequence = 0;

/** Drops library-scoped data when the window switches to another library. */
export function resetOutputRoots(): void {
  sequence += 1;
  outputRoots.items = [];
  outputRoots.loading = false;
  outputRoots.loaded = false;
  outputRoots.error = null;
}

export async function loadOutputRoots(force = false): Promise<void> {
  if (!force && outputRoots.loading) return;
  if (!force && outputRoots.loaded) return;
  const current = ++sequence;
  outputRoots.loading = true;
  outputRoots.error = null;
  try {
    const result = await api.adminOutputRootList();
    if (current !== sequence) return;
    outputRoots.items = result.roots;
    outputRoots.loaded = true;
  } catch (caught) {
    if (current !== sequence) return;
    outputRoots.error = normalizeError(caught);
    if (force) {
      outputRoots.items = [];
      outputRoots.loaded = false;
    }
  } finally {
    if (current === sequence) outputRoots.loading = false;
  }
}

export function rootById(rootId: string): OutputRootInfo | undefined {
  return outputRoots.items.find((root) => root.root_id === rootId);
}
