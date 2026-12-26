import type { ApiError, JsonObject, JsonValue } from "./common.ts";
import type { AssetClass, BatchStatus, FieldSourceKind, FileRole, FrameStructureMode, LifecycleState, RelationKind, ReviewStatus, WritableRelationKind } from "./enums.ts";

// ---------------------------------------------------------------------------
// Assets and metadata
// ---------------------------------------------------------------------------

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Point {
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

export interface GridSpec {
  columns: number;
  rows: number;
  origin: [number, number];
  cell: [number, number];
  gap: [number, number];
  order: "row_major" | "column_major";
}

export interface LifecycleInfo {
  status: LifecycleState;
  trashed_at?: string;
  purge_after?: string;
}

export interface FrameView {
  key: string;
  index: number;
  source_file: FileRole;
  source_file_ordinal?: number;
  rect: Rect;
  empty: boolean;
  rotated?: boolean;
  trim?: Rect;
  source_size?: Size;
  pivot?: Point;
}

export interface FrameMapView {
  mode: FrameStructureMode;
  grid?: GridSpec;
  frames: FrameView[];
}

export interface SequenceView {
  name: string;
  frames: string[];
  fps?: number;
  frame_durations_ms?: number[];
  loop: boolean;
  pivot?: Point;
}

export interface FrameStructureSummary {
  mode: FrameStructureMode;
  slot_count: number;
  empty_slot_count: number;
  cell_width?: number;
  cell_height?: number;
  playback_frame_count?: number;
  fps?: number;
  frame_durations_ms?: number[];
  total_duration_ms?: number;
  loop?: boolean;
  default_sequence?: string;
}

export interface TechnicalFacts {
  mime: string;
  size_bytes: number;
  sha256: string;
  source_width: number;
  source_height: number;
  has_alpha_channel: boolean;
  total_pixel_count: number;
  transparent_pixel_count: number;
  is_fully_opaque: boolean;
}

export interface FileRefView {
  role: FileRole;
  ordinal?: number;
  name: string;
  mime: string;
  blob_sha256: string;
  size_bytes: number;
  technical_facts?: TechnicalFacts;
}

/** A type alias (not an interface) so relation lists also satisfy `JsonValue`. */
export type AssetRelation = {
  kind: RelationKind;
  asset_id: string;
};

export interface MetadataFields {
  title?: string;
  summary?: string;
  description?: string;
  category?: string;
  series?: string;
  applicable_scenes?: string[];
  avoid_scenes?: string[];
  notes?: string;
  tags?: string[];
  relations?: AssetRelation[];
  collections?: string[];
}

export interface FieldSource {
  kind: FieldSourceKind;
  written_at: string;
  principal_id?: string;
  session_id?: string;
  adapter?: string;
  based_on_version_id?: string;
  review_status?: ReviewStatus;
  reviewed_at?: string;
  reviewer_id?: string;
  policy?: string;
  promotion_batch?: string;
}

export interface MetadataChange {
  field: string;
  before: JsonValue;
  after: JsonValue;
}

export interface MetadataRevisionEntry {
  revision: number;
  at: string;
  source: FieldSource;
  changes: MetadataChange[];
}

export interface MetadataView {
  revision: number;
  fields: MetadataFields;
  field_sources?: Record<string, FieldSource>;
  history?: MetadataRevisionEntry[];
}

export interface VersionView {
  version_id: string;
  asset_id: string;
  version_number: number;
  origin: string;
  created_at: string;
  created_by: { kind: string; principal_id?: string; session_id?: string };
  file_refs: FileRefView[];
  technical_facts: TechnicalFacts;
  frame_map: FrameMapView;
  sequences: SequenceView[];
  default_sequence?: string;
  frame_structure_summary: FrameStructureSummary;
}

export interface AssetDerivation {
  source_asset_id: string;
  source_version_id: string;
  selection: JsonObject;
  processor: { id: string; version: string };
  params: JsonObject;
  source_delivery_id?: string;
  source_delivery_item_index?: number;
  created_at: string;
}

export interface AssetView {
  asset_id: string;
  asset_class: AssetClass;
  lifecycle: LifecycleInfo;
  placement: { path: string };
  current_version_id: string;
  selected_version_id: string;
  metadata_revision: number;
  metadata: MetadataView;
  version: VersionView;
  derivation?: AssetDerivation;
  created_at: string;
  updated_at: string;
}

export interface SemanticSuggestion {
  summary?: string;
  description?: string;
  tags: string[];
  applicable_scenes?: string[];
  avoid_scenes?: string[];
  stage_hints?: {
    start_frame?: string | number;
    peak_frame?: string | number;
    fade_frame?: string | number;
  };
  confidence?: number;
  coverage: "full" | "partial";
  frames_seen: string[];
}

export interface MachineSuggestions {
  semantic?: SemanticSuggestion;
  source?: {
    provider_id: string;
    model: string;
    model_version: string;
    input_digest: string;
  };
  ocr_frame_count?: number;
}

export interface AssetGetItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  asset?: AssetView;
  suggestions?: MachineSuggestions;
}

export interface AssetsGetResult {
  items: AssetGetItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}

export interface UpdateMetadataItem {
  asset_id: string;
  expected_metadata_revision: number;
  expected_version?: string;
  mode?: "merge" | "fill_missing";
  patch: MetadataPatch;
}

export interface MetadataPatch {
  title?: string;
  summary?: string;
  description?: string;
  category?: string;
  series?: string;
  applicable_scenes?: string[];
  avoid_scenes?: string[];
  notes?: string;
  tags_add?: string[];
  tags_remove?: string[];
  relations_add?: { kind: WritableRelationKind; asset_id: string }[];
  relations_remove?: { kind: RelationKind; asset_id: string }[];
}

export interface UpdateMetadataItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  status:
    | "updated"
    | "unchanged"
    | "would_update"
    | "would_unchanged"
    | "failed"
    | string;
  changed_fields: string[];
  skipped_fields?: string[];
  metadata_revision?: number;
  metadata?: MetadataView;
}

export interface UpdateMetadataResult {
  dry_run: boolean;
  atomic: boolean;
  items: UpdateMetadataItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}

export interface UpdateMetadataParams {
  dry_run?: boolean;
  atomic?: boolean;
  items: UpdateMetadataItem[];
}

export type MergeDecision = "local" | "current" | "manual";

export interface MetadataMergeChoice {
  field: string;
  decision: MergeDecision;
  value?: JsonValue;
}

export interface MetadataMergeParams {
  asset_id: string;
  base_revision: number;
  expected_revision: number;
  patch: MetadataPatch;
  choices?: MetadataMergeChoice[];
  dry_run?: boolean;
}

export interface MetadataMergeConflict {
  field: string;
  base: JsonValue;
  local: JsonValue;
  current: JsonValue;
}

export interface MetadataMergeDecision {
  field: string;
  decision: MergeDecision;
  chosen_value?: JsonValue;
}

export type MetadataMergeStatus =
  | "merged"
  | "would_merge"
  | "no_changes"
  | "would_no_changes"
  | "needs_resolution";

export interface MetadataMergeResult {
  asset_id: string;
  base_revision: number;
  expected_revision: number;
  dry_run: boolean;
  status: MetadataMergeStatus;
  conflicts: MetadataMergeConflict[];
  applied_fields: string[];
  decisions: MetadataMergeDecision[];
  revision?: number;
  metadata?: MetadataView;
}

export interface RevertMetadataParams {
  dry_run?: boolean;
  atomic?: boolean;
  items: { asset_id: string; expected_metadata_revision: number; to_revision: number; fields?: string[] }[];
}

export interface ReviewMetadataParams {
  dry_run?: boolean;
  atomic?: boolean;
  items: { asset_id: string; expected_metadata_revision: number; fields: string[] }[];
}

export interface ReviewMetadataItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  status: string;
  fields: string[];
  metadata_revision: number;
}

export interface ReviewMetadataResult {
  dry_run: boolean;
  atomic: boolean;
  items: ReviewMetadataItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}
