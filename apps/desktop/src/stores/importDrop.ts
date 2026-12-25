/**
 * App-level file drop hand-off. The native drag-drop listener lives in `App`
 * so dropping anywhere in the connected window can open the import view.
 */

import { reactive } from "vue";

export interface ImportDropState {
  /** True while files are dragged over the connected window. */
  dragging: boolean;
  /** Paths waiting for the import wizard's file-picker step. */
  pendingPaths: string[];
}

export const importDrop = reactive<ImportDropState>({
  dragging: false,
  pendingPaths: [],
});

export function setImportDragging(active: boolean): void {
  importDrop.dragging = active;
}

/** Queues dropped paths in order, ignoring blanks and duplicates. */
export function queueImportDropPaths(paths: readonly string[]): number {
  const existing = new Set(importDrop.pendingPaths);
  let added = 0;
  for (const raw of paths) {
    const path = raw.trim();
    if (!path || existing.has(path)) continue;
    importDrop.pendingPaths.push(path);
    existing.add(path);
    added += 1;
  }
  return added;
}

/** Removes and returns the queued paths for the import view to process. */
export function takeImportDropPaths(): string[] {
  if (importDrop.pendingPaths.length === 0) return [];
  return importDrop.pendingPaths.splice(0, importDrop.pendingPaths.length);
}

export function clearImportDrop(): void {
  importDrop.dragging = false;
  importDrop.pendingPaths.splice(0, importDrop.pendingPaths.length);
}
