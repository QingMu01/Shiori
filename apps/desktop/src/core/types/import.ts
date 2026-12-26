import type { FileRefView, FrameMapView, FrameStructureSummary, GridSpec, LifecycleInfo, MergeDecision, MetadataFields, Point, Rect, SequenceView, Size, TechnicalFacts, VersionView } from "./assets.ts";
import type { ApiError, JsonObject, JsonValue } from "./common.ts";
import type { AssetClass, BatchStatus, FileRole, FrameStructureMode, PreviewBackground } from "./enums.ts";
import type { PreviewManifest } from "./preview.ts";

// ---------------------------------------------------------------------------
// Imports, frame structure and lifecycle (stage 3.1)
// ---------------------------------------------------------------------------

export interface Placement {
  path: string;
}

export interface CoreWarning {
  code: string;
  message: string;
  details?: JsonObject;
}

export interface FrameSpec {
  key: string;
  source_file?: FileRole;
  source_file_ordinal?: number;
  rect?: Rect;
  rotated?: boolean;
  trim?: Rect;
  source_size?: Size;
  pivot?: Point;
  empty?: boolean;
}

export interface SequenceSpec {
  name: string;
  frames: string[];
  fps?: number;
  frame_durations_ms?: number[];
  loop: boolean;
  pivot?: Point;
}

export interface FrameStructureSpec {
  mode: FrameStructureMode;
  grid?: GridSpec;
  empty_keys?: string[];
  frames?: FrameSpec[];
  sequences?: SequenceSpec[];
}

export type ImportMetadata = Omit<MetadataFields, "relations" | "collections">;

export interface ImportManifestFile {
  role: FileRole;
  source: string;
  name?: string;
}

export interface ImportManifestItem {
  source: string;
  files?: ImportManifestFile[];
  metadata?: ImportMetadata;
  placement?: Placement;
  frame_structure?: FrameStructureSpec;
}

export interface ImportManifest {
  items: ImportManifestItem[];
}

export interface ImportPreviewOptions {
  background?: PreviewBackground;
  columns?: number;
  render_previews?: boolean;
}

export interface ImportPlanParams {
  root_id?: string;
  upload_id?: string;
  manifest: ImportManifest;
  preview_options?: ImportPreviewOptions;
}

export interface ImportDraftItem {
  asset_class: AssetClass;
  source_sha256: string;
  size_bytes: number;
  technical_facts: TechnicalFacts;
  file_refs: FileRefView[];
  frame_map: FrameMapView;
  sequences: SequenceView[];
  frame_structure_summary: FrameStructureSummary;
  metadata: MetadataFields;
  placement?: Placement;
  draft_previews: PreviewManifest[];
}

export interface ImportPlanItemResult {
  index: number;
  source: string;
  ok: boolean;
  error?: ApiError;
  warnings: CoreWarning[];
  draft?: ImportDraftItem;
}

export interface ImportPlanResult {
  draft_id: string;
  expires_at: string;
  items: ImportPlanItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}

export interface ImportCommitParams {
  draft_id: string;
}

export interface ImportCommitResult {
  job_id: string;
  draft_id: string;
  status: "queued" | string;
}

export type DetectSourceKind = "atlas_description" | "detected" | "single";

export interface DetectFrameStructureParams {
  root_id?: string;
  upload_id?: string;
  source: string;
}

export interface DetectFrameStructureCandidate {
  candidate_id: string;
  source_kind: DetectSourceKind | string;
  label: string;
  confidence: number;
  frame_structure: FrameStructureSpec;
  frame_structure_summary: FrameStructureSummary;
  warnings: CoreWarning[];
}

export interface DetectFrameStructureResult {
  source: string;
  source_width: number;
  source_height: number;
  source_sha256: string;
  candidates: DetectFrameStructureCandidate[];
}

export interface FrameStructureDiff {
  changed: boolean;
  mode_changed: boolean;
  grid_changed: boolean;
  frame_keys_added: string[];
  frame_keys_removed: string[];
  frames_changed: { frame_key: string; fields: string[] }[];
  frames_reordered: boolean;
  sequences_added: string[];
  sequences_removed: string[];
  sequences_changed: { name: string; fields: string[] }[];
}

export interface PlannedVersion {
  asset_class: AssetClass;
  technical_facts: TechnicalFacts;
  file_refs: FileRefView[];
  frame_map: FrameMapView;
  sequences: SequenceView[];
  frame_structure_summary: FrameStructureSummary;
}

export interface SetFrameStructureParams {
  asset_id: string;
  expected_version: string;
  frame_structure: FrameStructureSpec;
  dry_run?: boolean;
}

export interface FrameStructureMergeChoice {
  field?: string;
  decision?: MergeDecision;
  value?: JsonValue;
}

export interface FrameStructureMergeParams {
  asset_id: string;
  base_version_id: string;
  expected_version_id: string;
  frame_structure: FrameStructureSpec;
  choices?: FrameStructureMergeChoice[];
  dry_run?: boolean;
}

export interface FrameStructureMergeDecision {
  field?: string;
  decision: MergeDecision;
  value?: JsonValue;
}

export type FrameStructureMergeStatus = "merged" | "would_merge" | "no_changes" | "would_no_changes";

export interface FrameStructureMergeResult {
  asset_id: string;
  base_version_id: string;
  expected_version_id: string;
  dry_run: boolean;
  status: FrameStructureMergeStatus;
  version_id?: string;
  version_number?: number;
  summary?: FrameStructureSummary;
  diff?: FrameStructureDiff;
  decisions: FrameStructureMergeDecision[];
}

export interface SetFrameStructureResult {
  asset_id: string;
  dry_run: boolean;
  applied: boolean;
  changed: boolean;
  status: string;
  previous_version_id: string;
  current_version_id: string;
  new_version_id?: string;
  version?: VersionView;
  plan?: PlannedVersion;
  diff: FrameStructureDiff;
  warnings: CoreWarning[];
}

export interface MoveAssetItem {
  asset_id: string;
  expected_version?: string;
  expected_placement?: Placement;
  placement: Placement;
}

export interface MoveAssetsParams {
  dry_run?: boolean;
  items: MoveAssetItem[];
}

export interface MoveAssetItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  changed: boolean;
  status: string;
  placement?: Placement;
}

export interface MoveAssetsResult {
  dry_run: boolean;
  items: MoveAssetItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}

export interface LifecycleItemRequest {
  asset_id: string;
  expected_version?: string;
  placement?: Placement;
}

export interface LifecycleBatchParams {
  dry_run?: boolean;
  items: LifecycleItemRequest[];
}

export interface LifecycleItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  changed: boolean;
  status: string;
  lifecycle?: LifecycleInfo;
  purge_after?: string;
  placement?: Placement;
}

export interface LifecycleBatchResult {
  dry_run: boolean;
  items: LifecycleItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}

export interface ReplaceContentParams {
  asset_id: string;
  expected_version: string;
  root_id?: string;
  upload_id?: string;
  source: string;
  files?: ImportManifestFile[];
  frame_structure?: FrameStructureSpec;
  reuse_frame_structure?: boolean;
  dry_run?: boolean;
}

export interface ReplaceContentResult {
  asset_id: string;
  dry_run: boolean;
  applied: boolean;
  previous_version_id: string;
  current_version_id: string;
  new_version_id?: string;
  version?: VersionView;
  plan?: PlannedVersion;
  warnings: CoreWarning[];
}

export interface RestoreVersionParams {
  asset_id: string;
  expected_version: string;
  version_id: string;
  dry_run?: boolean;
}

export interface RestoreVersionResult {
  asset_id: string;
  dry_run: boolean;
  applied: boolean;
  changed: boolean;
  status: string;
  previous_version_id: string;
  current_version_id: string;
  new_version_id?: string;
  version?: VersionView;
  plan?: PlannedVersion;
  restored_from_version_id: string;
  warnings: CoreWarning[];
}

export interface RetentionPolicy {
  trash_retention_seconds: number;
  updated_at?: string;
}

export interface RetentionPurgeItemRequest {
  asset_id: string;
  expected_version?: string;
}

export interface RetentionPurgeParams {
  dry_run?: boolean;
  items: RetentionPurgeItemRequest[];
}

export interface PurgeBatchItemResult {
  asset_id: string;
  ok: boolean;
  error?: ApiError;
  applied: boolean;
  changed: boolean;
  status: string;
  lifecycle?: LifecycleInfo;
}

export interface PurgeBatchResult {
  dry_run: boolean;
  items: PurgeBatchItemResult[];
  success_count: number;
  failure_count: number;
  status: BatchStatus;
}
