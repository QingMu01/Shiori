import type { JsonValue } from "./common.ts";
import type { FieldPolicyMode } from "./enums.ts";

// ---------------------------------------------------------------------------
// Administration
// ---------------------------------------------------------------------------

export interface FieldPolicy {
  field: string;
  mode: FieldPolicyMode;
  allowed_kinds: string[];
  updated_at: string;
}

export interface TagPromotionPolicy {
  enabled: boolean;
  min_confidence: number;
  updated_at: string;
}

export interface TagPromotion {
  promotion_id: string;
  batch_key: string;
  asset_id: string;
  version_id: string;
  from_revision: number;
  to_revision: number;
  tags: string[];
  provider_id: string;
  model: string;
  model_version: string;
  created_at: string;
  reverted_at?: string;
}

export interface ControlledTerm {
  canonical: string;
  aliases: string[];
}

export interface ImportRootInfo {
  root_id: string;
  path: string;
  label?: string;
  added_at: string;
}

export interface AuditEventView {
  seq: number;
  at: string;
  principal?: { kind: string; id: string };
  session_id?: string;
  adapter?: string;
  request_id?: string;
  command: string;
  resource?: string;
  result: string;
  error_code?: string;
  detail: JsonValue;
}

export interface AuditReadResult {
  events: AuditEventView[];
  next_seq: number;
  has_more: boolean;
}

export interface GcResult {
  removed_blobs: number;
  removed_bytes: number;
  removed_tmp_files: number;
  removed_blob_hashes: string[];
  removed_export_staging?: number;
}
