/**
 * Pure layout helpers for preview thumbnails.
 *
 * Contact sheets keep the requested column count even when fewer frames exist,
 * so trailing cells are transparent. Cropping to the populated frame cells
 * keeps cards free of large empty checkerboard areas without regenerating the
 * preview in Core.
 */

import type { PreviewManifest, Rect } from "../types/index.ts";

/** Label band above each frame cell (contract §9.3 preview layout). */
const PREVIEW_LABEL_HEIGHT = 16;

/** Extra viewport margin so the next card row starts loading before scrolling into view. */
export const THUMBNAIL_LAZY_ROOT_MARGIN = "200px 0px";

export type ThumbnailLoadMode = "inline" | "load" | "observe" | "idle";

export interface ThumbnailLoadInput {
  hasInline: boolean;
  hasPreview: boolean;
  lazy: boolean;
  observerAvailable: boolean;
  /** True once a lazy thumbnail entered the viewport. */
  activated: boolean;
}

/** Decides whether a thumbnail renders inline, loads now, waits for intersection or stays empty. */
export function thumbnailLoadMode(input: ThumbnailLoadInput): ThumbnailLoadMode {
  if (input.hasInline) return "inline";
  if (!input.hasPreview) return "idle";
  if (input.lazy && input.observerAvailable && !input.activated) return "observe";
  return "load";
}

/**
 * Returns the pixel region of a preview manifest that contains rendered frame
 * cells, including their label bands and excluding unused trailing cells and
 * layout margins. Returns null when no usable frame rectangle exists.
 */
export function previewContentCrop(manifest: PreviewManifest): Rect | null {
  if (!(manifest.width > 0) || !(manifest.height > 0)) return null;
  let left = Number.POSITIVE_INFINITY;
  let top = Number.POSITIVE_INFINITY;
  let right = Number.NEGATIVE_INFINITY;
  let bottom = Number.NEGATIVE_INFINITY;
  for (const frame of manifest.frames) {
    const rect = frame.preview_rect;
    if (![rect.x, rect.y, rect.width, rect.height].every((value) => Number.isFinite(value))) continue;
    if (rect.width <= 0 || rect.height <= 0) continue;
    const cellLeft = Math.max(0, rect.x);
    const cellTop = Math.max(0, rect.y - PREVIEW_LABEL_HEIGHT);
    const cellRight = Math.min(manifest.width, rect.x + rect.width);
    const cellBottom = Math.min(manifest.height, rect.y + rect.height);
    if (cellRight <= cellLeft || cellBottom <= cellTop) continue;
    left = Math.min(left, cellLeft);
    top = Math.min(top, cellTop);
    right = Math.max(right, cellRight);
    bottom = Math.max(bottom, cellBottom);
  }
  if (!Number.isFinite(left) || !Number.isFinite(top)) return null;
  if (right <= left || bottom <= top) return null;
  return { x: left, y: top, width: right - left, height: bottom - top };
}
