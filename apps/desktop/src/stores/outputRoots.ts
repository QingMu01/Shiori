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

export async function loadOutputRoots(force = false): Promise<void> {
  if (outputRoots.loading) return;
  if (outputRoots.loaded && !force) return;
  const current = ++sequence;
  outputRoots.loading = true;
  outputRoots.error = null;
  try {
    const result = await api.adminOutputRootList();
    if (current !== sequence) return;
    outputRoots.items = result.roots;
    outputRoots.loaded = true;
  } catch (caught) {
    if (current === sequence) outputRoots.error = normalizeError(caught);
  } finally {
    if (current === sequence) outputRoots.loading = false;
  }
}

export function rootById(rootId: string): OutputRootInfo | undefined {
  return outputRoots.items.find((root) => root.root_id === rootId);
}
