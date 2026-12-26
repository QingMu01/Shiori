import type { Point } from "./assets.ts";
import type { AssetClass, ExportScope } from "./enums.ts";
import type { ImportMetadata, Placement } from "./import.ts";

// ---------------------------------------------------------------------------
// Save-as (stage 3.2)
// ---------------------------------------------------------------------------

export interface SaveAsTiming {
  fps?: number;
  frame_durations_ms?: number[];
  loop: boolean;
  pivot?: Point;
}

export interface SaveAsSelection {
  scope?: ExportScope;
  sequence?: string;
  frame_keys?: string[];
  timing?: SaveAsTiming;
}

export interface SaveAsParams {
  asset_id: string;
  version_id?: string;
  selection?: SaveAsSelection;
  placement?: Placement;
  metadata?: ImportMetadata;
  delivery_id?: string;
  delivery_item_index?: number;
}

export interface SaveAsSubmitResult {
  job_id: string;
  status: string;
}

export interface SaveAsJobResult {
  asset_id: string;
  version_id: string;
  asset_class: AssetClass;
  source_asset_id: string;
  source_version_id: string;
  frame_count: number;
  file_count: number;
  created_blob_count: number;
  total_bytes: number;
}
