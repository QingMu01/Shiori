import type { ApiError } from "./common.ts";
import type { BatchStatus } from "./enums.ts";

// ---------------------------------------------------------------------------
// Collections
// ---------------------------------------------------------------------------

export interface CollectionView {
  collection_id: string;
  name: string;
  description?: string;
  revision: number;
  member_count: number;
  created_at: string;
  updated_at: string;
}

export interface CollectionsListResult {
  collections: CollectionView[];
}

export type CollectionOperation =
  | { op: "create"; name: string; description?: string }
  | {
      op: "rename";
      collection_id: string;
      expected_revision?: number;
      name?: string;
      description?: string;
    }
  | { op: "delete"; collection_id: string; expected_revision?: number }
  | { op: "add_members"; collection_id: string; asset_ids: string[] }
  | { op: "remove_members"; collection_id: string; asset_ids: string[] };

export interface CollectionOperationResult {
  index: number;
  op: string;
  ok: boolean;
  error?: ApiError;
  collection_id?: string;
  name?: string;
  revision?: number;
  status: string;
  added?: string[];
  removed?: string[];
  unchanged?: string[];
  failed?: { asset_id: string; error: ApiError }[];
}

export interface CollectionsUpdateResult {
  dry_run: boolean;
  atomic: boolean;
  status: BatchStatus;
  success_count: number;
  failure_count: number;
  operations: CollectionOperationResult[];
}
