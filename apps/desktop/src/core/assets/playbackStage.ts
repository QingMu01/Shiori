/**
 * Pure geometry and progress helpers for the draft playback stage.
 *
 * Draft preview PNGs already have each frame rendered at its `preview_rect`
 * (rotation, trim, multi-file composition and the chosen background are baked
 * into the preview image), so the stage only crops that rectangle. Cropping
 * stays on the preview pixel grid; any scaling is presentation-only and keeps
 * the frame's aspect ratio.
 */

import type { PreviewFrame, PreviewManifest, Rect, Size } from "../types/index.ts";

export interface StageScene {
  preview: PreviewManifest;
  frame: PreviewFrame;
}

export interface StageCrop {
  /** Source rectangle inside the preview image, clipped to its bounds. */
  source: Rect;
  width: number;
  height: number;
  empty: boolean;
}

export interface StageResolution {
  scene: StageScene;
  crop: StageCrop;
}

/** Clips a frame's preview_rect to the preview image; null when unusable. */
export function stageCropForFrame(
  preview: Pick<PreviewManifest, "width" | "height">,
  frame: Pick<PreviewFrame, "preview_rect" | "empty">,
): StageCrop | null {
  const rect = frame.preview_rect;
  const values = [rect.x, rect.y, rect.width, rect.height, preview.width, preview.height];
  if (!values.every((value) => Number.isFinite(value))) return null;
  if (preview.width <= 0 || preview.height <= 0) return null;
  if (rect.width <= 0 || rect.height <= 0) return null;
  const x = Math.max(0, rect.x);
  const y = Math.max(0, rect.y);
  const right = Math.min(preview.width, rect.x + rect.width);
  const bottom = Math.min(preview.height, rect.y + rect.height);
  const width = right - x;
  const height = bottom - y;
  if (!(width > 0) || !(height > 0)) return null;
  return { source: { x, y, width, height }, width, height, empty: frame.empty };
}

/**
 * Selects the manifest and frame for a playback position. The filmstrip is
 * rendered in playback order, so its position mirrors the sequence timeline
 * (including repeated frame keys). Slot overlay is a keyed fallback when no
 * filmstrip is available.
 */
export function stageSceneForPosition(
  previews: readonly PreviewManifest[],
  position: number | null | undefined,
  frameKey?: string | null,
): StageScene | null {
  const filmstrip = previews.find((preview) => preview.kind === "filmstrip");
  if (
    filmstrip &&
    typeof position === "number" &&
    Number.isInteger(position) &&
    position >= 0
  ) {
    const frame =
      filmstrip.frames.find((item) => item.index === position) ??
      filmstrip.frames[position];
    if (frame) return { preview: filmstrip, frame };
  }
  const overlay = previews.find((preview) => preview.kind === "slot_overlay");
  if (overlay && typeof frameKey === "string" && frameKey !== "") {
    const frame = overlay.frames.find((item) => item.frame_key === frameKey);
    if (frame) return { preview: overlay, frame };
  }
  const single = previews.find((preview) => preview.kind === "frame" && preview.frames.length > 0);
  if (single) {
    const frame = single.frames.find((item) => item.frame_key === frameKey) ?? single.frames[0];
    if (frame) return { preview: single, frame };
  }
  return null;
}

/** Resolves both the preview/frame pair and its clipped crop rectangle. */
export function resolveStageFrame(
  previews: readonly PreviewManifest[],
  position: number | null | undefined,
  frameKey?: string | null,
): StageResolution | null {
  const scene = stageSceneForPosition(previews, position, frameKey);
  if (!scene) return null;
  const crop = stageCropForFrame(scene.preview, scene.frame);
  if (!crop) return null;
  return { scene, crop };
}

/** Uses one uniform scale for every frame in the preview so sizes stay comparable. */
export function stageDisplayScale(
  frames: readonly Pick<PreviewFrame, "preview_rect">[],
  maxWidth: number,
  maxHeight: number,
): number {
  if (!(maxWidth > 0) || !(maxHeight > 0)) return 1;
  let width = 0;
  let height = 0;
  for (const frame of frames) {
    const rect = frame.preview_rect;
    if (!Number.isFinite(rect.width) || !Number.isFinite(rect.height)) continue;
    width = Math.max(width, rect.width);
    height = Math.max(height, rect.height);
  }
  if (width <= 0 || height <= 0) return 1;
  return Math.min(maxWidth / width, maxHeight / height);
}

/** Presentation-only size that keeps the crop's aspect ratio. */
export function stageDisplaySize(
  source: Pick<Rect, "width" | "height">,
  scale: number,
): Size {
  if (!(scale > 0) || !Number.isFinite(scale)) {
    return { width: source.width, height: source.height };
  }
  return { width: source.width * scale, height: source.height * scale };
}

/** Fraction (0..1) of playback covered at `elapsedMs`; loop wraps. */
export function playbackProgress(elapsedMs: number, totalMs: number, loop: boolean): number {
  if (!(totalMs > 0) || !Number.isFinite(totalMs)) return 0;
  const time = Number.isFinite(elapsedMs) && elapsedMs > 0 ? elapsedMs : 0;
  if (loop) return (time % totalMs) / totalMs;
  return Math.min(time, totalMs) / totalMs;
}
