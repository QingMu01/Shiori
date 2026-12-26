import type { AssetClass } from "./enums.ts";
import type { Placement } from "./import.ts";

// ---------------------------------------------------------------------------
// Trash listing (0.2.0)
// ---------------------------------------------------------------------------

export interface TrashListItem {
  asset_id: string;
  version_id: string;
  asset_class: AssetClass;
  title?: string;
  trashed_at: string;
  purge_after: string;
  placement: Placement;
}

export interface TrashListParams {
  limit?: number;
  cursor?: string;
}

export interface TrashListResult {
  items: TrashListItem[];
  total: number;
  has_more: boolean;
  next_cursor?: string;
}
