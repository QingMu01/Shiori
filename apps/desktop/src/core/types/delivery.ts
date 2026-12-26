import type { ApiError } from "./common.ts";
import type { DeliveryStatus, ExportMode, ExportScope } from "./enums.ts";

// ---------------------------------------------------------------------------
// Exports and deliveries (stage 3.2)
// ---------------------------------------------------------------------------

export interface ExportItemRequest {
  asset_id: string;
  version_id?: string;
}

export interface ExportSelection {
  scope?: ExportScope;
  sequence?: string;
  frame_keys?: string[];
}

export interface ExportSpec {
  mode?: ExportMode;
  format?: "png";
  selection?: ExportSelection;
}

export interface ExportParams {
  target_dir: string;
  relative_dir?: string;
  spec?: ExportSpec;
  items: ExportItemRequest[];
}

export interface ExportSubmitItem {
  index: number;
  asset_id: string;
  version_id: string;
  asset_class: string;
  output_count: number;
  output_bytes?: number;
}

export interface ExportSubmitResult {
  job_id: string;
  delivery_id: string;
  status: string;
  target_path: string;
  processor: { id: string; version: string };
  items: ExportSubmitItem[];
}

export interface ExportJobItemResult {
  index: number;
  asset_id: string;
  version_id: string;
  ok: boolean;
  status: string;
  output_count: number;
  output_bytes: number;
  error?: ApiError;
}

export interface ExportJobResult {
  delivery_id: string;
  target_path: string;
  manifest_sha256: string;
  manifest_size_bytes: number;
  items: ExportJobItemResult[];
  success_count: number;
  failure_count: number;
  aborted: boolean;
}

export interface DeliverySummary {
  delivery_id: string;
  job_id: string;
  status: DeliveryStatus;
  target_path: string;
  manifest_schema?: string;
  manifest_sha256?: string;
  manifest_size_bytes?: number;
  processor: { id: string; version: string };
  item_count: number;
  output_count: number;
  total_bytes: number;
  created_at: string;
  started_at?: string;
  delivered_at?: string;
  failed_at?: string;
  error?: ApiError;
}

export interface DeliveriesListParams {
  status?: DeliveryStatus;
  limit?: number;
  cursor?: string;
}

export interface DeliveriesListResult {
  deliveries: DeliverySummary[];
  next_cursor?: string;
  has_more: boolean;
}

export interface DeliveriesGetParams {
  delivery_id: string;
  include_manifest?: boolean;
}

export interface DeliveryView {
  delivery: DeliverySummary;
  manifest_json?: string;
}
