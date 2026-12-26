/** Pure helpers for library paths, default search and trash presentation. */

import type { LifecycleBatchParams, Placement, SearchParams } from "./types/index.ts";

export function libraryNameFromPath(path: string | null | undefined): string {
  const raw = (path ?? "").trim();
  if (!raw) return "素材库";
  const parts = raw.split(/[\\/]+/).filter((part) => part.length > 0);
  const last = parts[parts.length - 1];
  if (!last || /^[A-Za-z]:$/.test(last)) return "素材库";
  return last;
}

/** Params for the library's first read: all active assets, no keyword or filters. */
export function emptySearchParams(limit = 24): SearchParams {
  return {
    filters: {},
    limit,
    preview: { kind: "contact_sheet", background: "checkerboard", columns: 4 },
  };
}

function parseTimestamp(value: string | number | Date): number | null {
  if (value instanceof Date) {
    const time = value.getTime();
    return Number.isNaN(time) ? null : time;
  }
  if (typeof value === "number") return Number.isFinite(value) ? value : null;
  if (!value.trim()) return null;
  const time = Date.parse(value);
  return Number.isNaN(time) ? null : time;
}

/** Short Chinese countdown until the retention worker can purge a trashed asset. */
export function formatTrashCountdown(
  purgeAfter: string | null | undefined,
  now: string | number | Date = Date.now(),
): string {
  if (!purgeAfter) return "未知";
  const target = parseTimestamp(purgeAfter);
  const current = parseTimestamp(now);
  if (target === null || current === null) return "未知";
  const remainingMs = target - current;
  if (remainingMs <= 0) return "已到期，等待清除";
  const totalSeconds = Math.floor(remainingMs / 1000);
  if (totalSeconds < 60) return "即将清除";
  const totalMinutes = Math.floor(totalSeconds / 60);
  if (totalMinutes < 60) return `剩余 ${totalMinutes} 分钟`;
  const totalHours = Math.floor(totalMinutes / 60);
  if (totalHours < 24) {
    const minutes = totalMinutes % 60;
    return minutes > 0 ? `剩余 ${totalHours} 小时 ${minutes} 分钟` : `剩余 ${totalHours} 小时`;
  }
  const days = Math.floor(totalHours / 24);
  const hours = totalHours % 24;
  return hours > 0 ? `剩余 ${days} 天 ${hours} 小时` : `剩余 ${days} 天`;
}

export function formatPlacement(placement: Placement | string | null | undefined): string {
  if (placement === null || placement === undefined) return "—";
  const path = (typeof placement === "string" ? placement : placement.path).trim();
  if (!path || path === "/") return "根目录";
  return path;
}

export interface TrashRestoreItemInput {
  asset_id: string;
  placement?: string;
}

/** Restore params for trashed assets, optionally overriding the conflicted placement. */
export function buildTrashRestoreParams(
  selection: readonly (string | TrashRestoreItemInput)[],
  placementPath?: string,
): LifecycleBatchParams {
  const fallbackPlacement = placementPath?.trim() ?? "";
  const items: LifecycleBatchParams["items"] = [];
  for (const entry of selection) {
    const assetId = (typeof entry === "string" ? entry : entry.asset_id).trim();
    if (!assetId) continue;
    const placement = (typeof entry === "string" ? "" : entry.placement?.trim() ?? "") || fallbackPlacement;
    items.push(placement ? { asset_id: assetId, placement: { path: placement } } : { asset_id: assetId });
  }
  return { items };
}
