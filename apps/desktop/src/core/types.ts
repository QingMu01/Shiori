/**
 * Hand-written mirrors of the Core API DTOs this window uses
 * (docs/contracts/core-api.md v0.21). Optional fields are absent, not null.
 *
 * Enum unions list the values known today; Core may add values within the same
 * API version, so every display helper takes the raw string and falls back to
 * showing it instead of failing to decode.
 */

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

export type JsonObject = { [key: string]: JsonValue };

/** Loosely typed request params; the thin API layer passes them to Core as-is. */
export type Params = object;

export interface ApiError {
  code: string;
  message: string;
  retryable: boolean;
  details: JsonObject;
}

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

export type AssetClass = "static_image" | "frame_sequence";
export type FrameStructureMode = "single" | "grid" | "explicit" | "files";
export type FileRole =
  | "primary"
  | "attachment"
  | "atlas_metadata"
  | "texture"
  | "skeleton"
  | "other";
export type LifecycleState = "active" | "trashed" | "purged";
export type CapabilityTier = "read_only" | "metadata_write" | "full_content_write";
export type SessionStatus = "active" | "expired" | "revoked";
export type PrincipalKind = "ai" | "human";
export type ApprovalRequesterKind = "ai" | "human" | "admin";
export type FieldSourceKind = "import" | "ai" | "human" | "admin" | "system";
export type ReviewStatus = "unreviewed" | "accepted";
export type FieldPolicyMode = "open" | "restricted";
export type RelationKind = "variant_of" | "alternative_to" | "references" | "derived_from";
export type WritableRelationKind = "variant_of" | "alternative_to" | "references";
export type JobStatus = "queued" | "running" | "succeeded" | "partial" | "failed" | "cancelled";
export type JobKind = "import_commit" | "analysis_batch" | "export_assets" | "save_as";
export type TaskKind = "semantic_analysis" | "text_embedding" | "visual_embedding" | "ocr";
export type UsageTaskKind = TaskKind | "query_embedding" | "multimodal_rerank";
export type ProviderCapability = TaskKind | "multimodal_rerank";
export type AnalysisTrigger = "auto" | "manual" | "scheduled";
export type PreviewKind = "frame" | "contact_sheet" | "filmstrip" | "slot_overlay";
export type PreviewBackground = "checkerboard" | "light" | "dark";
export type BatchStatus = "succeeded" | "partial" | "failed";
export type DeliveryStatus = "queued" | "running" | "delivered" | "failed";
export type ExportMode = "frames" | "source_files";
export type ExportScope = "sequence" | "frames" | "all";
export type ApprovalStatus = "pending" | "approved" | "denied" | "expired" | "revoked" | "consumed";
export type ApprovalDecision = "approve" | "deny";
export type RebuildIndexScope = "all" | "search";
export type HitReasonKind =
  | "lexical"
  | "filter"
  | "semantic"
  | "derived"
  | "text_vector"
  | "visual_vector"
  | "frame"
  | "rerank";

/** The ten writable descriptive fields, in the fixed order Core reports them. */
export type DescriptiveField =
  | "title"
  | "summary"
  | "description"
  | "category"
  | "series"
  | "applicable_scenes"
  | "avoid_scenes"
  | "notes"
  | "tags"
  | "relations";

export type MetadataFieldName = DescriptiveField | "collections";

// ---------------------------------------------------------------------------
// Server and sessions
// ---------------------------------------------------------------------------

export interface ServerInfo {
  protocol_version: string;
  api_version: string;
  server_version: string;
  library_id: string;
  library_schema_version: number;
  started_at: string;
  pid?: number;
  event_seq?: number;
  index_generation: number;
  derived_paused: boolean;
  supported_asset_classes: string[];
  supported_preview_kinds: string[];
  max_request_bytes: number;
  max_response_bytes: number;
}

export interface AdminServerInfo {
  server: ServerInfo;
  runtime_dir: string;
  library_path: string;
}

export interface SearchServiceStatus {
  enabled: boolean;
  endpoint?: string;
  snapshot_path: string;
  snapshot_exists: boolean;
  snapshot_valid: boolean;
  snapshot_library_id?: string;
  snapshot_index_generation?: number;
  snapshot_generated_at?: string;
  snapshot_sha256?: string;
  snapshot_document_count: number;
  current_index_generation: number;
  snapshot_in_sync: boolean;
}

export interface SearchServiceSetResult {
  enabled: boolean;
  endpoint?: string;
  changed: boolean;
}

export interface SearchServiceSyncResult {
  library_id: string;
  index_generation: number;
  document_count: number;
  snapshot_sha256: string;
  generated_at: string;
  snapshot_path: string;
}

export interface PrincipalRef {
  kind: PrincipalKind;
  id: string;
  display_name?: string;
}

export interface SessionQuota {
  max_requests_per_minute?: number;
  max_requests_per_day?: number;
  max_batch_size?: number;
  max_content_bytes?: number;
}

export interface SessionInfo {
  session_id: string;
  principal: PrincipalRef;
  adapter: string;
  client_name?: string;
  tier: CapabilityTier;
  scope: { library_id: string };
  status: SessionStatus;
  created_at: string;
  expires_at: string;
  never_expires?: boolean;
  last_used_at?: string;
  revoked_at?: string;
  quota: SessionQuota;
}

export interface SessionWhoAmIResult {
  is_admin: boolean;
  principal: PrincipalRef;
  effective_tier: CapabilityTier | null;
  session: SessionInfo | null;
}

export interface IssueSessionResult {
  session: SessionInfo;
  token: string;
}

export interface SessionListResult {
  sessions: SessionInfo[];
}

export interface SessionResult {
  session: SessionInfo;
}

export interface RevokeSessionResult {
  session_id: string;
  revoked_at: string;
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

export interface Event {
  seq: number;
  event_type: string;
  at: string;
  data: JsonObject;
}

export interface EventsReadResult {
  events: Event[];
  next_seq: number;
  latest_seq: number;
  oldest_available_seq: number;
  has_more: boolean;
  gap: boolean;
  /** Stream epoch; Core bumps it on restore so clients re-read their views. */
  stream_epoch?: number;
}

export interface EventsWatchResult extends EventsReadResult {
  stream_epoch: number;
  timed_out: boolean;
}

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

// ---------------------------------------------------------------------------
// Search and facets
// ---------------------------------------------------------------------------

export interface SearchFilters {
  asset_class?: AssetClass;
  mime?: string;
  width?: number;
  height?: number;
  cell_size?: { width: number; height: number };
  transparent?: boolean;
  has_alpha_channel?: boolean;
  frame_structure_mode?: FrameStructureMode;
  slot_count?: number;
  playback_frame_count?: number;
  fps?: number;
  loop?: boolean;
  missing_fields?: string[];
  tags?: string[];
  collection_ids?: string[];
  series?: string;
}

export interface SearchPreviewRequest {
  kind: PreviewKind;
  background?: PreviewBackground;
  inline?: boolean;
  columns?: number;
}

export interface SearchParams {
  query?: string;
  filters?: SearchFilters;
  limit?: number;
  cursor?: string;
  preview?: SearchPreviewRequest;
  result_level?: "asset" | "frame";
}

export interface SearchInterpretation {
  raw_query?: string;
  terms: string[];
  explicit_filters: JsonObject;
  parsed_constraints: JsonObject;
  effective_filters: JsonObject;
  soft_intents: { kind: string; value: string; term: string }[];
  alias_matches: { canonical: string; matched: string }[];
  frame_stage?: string;
  frame_direction?: string;
}

export interface SearchFacts {
  source_width: number;
  source_height: number;
  cell_width?: number;
  cell_height?: number;
  frame_structure_mode: FrameStructureMode;
  slot_count: number;
  empty_slot_count: number;
  playback_frame_count?: number;
  fps?: number;
  frame_durations_ms?: number[];
  total_duration_ms?: number;
  loop?: boolean;
  has_alpha_channel: boolean;
  transparent_pixel_count: number;
  is_fully_opaque: boolean;
}

export interface HitReason {
  kind: HitReasonKind;
  field: string;
  detail: string;
}

export interface PreviewRef {
  preview_id: string;
  kind: PreviewKind;
  background: PreviewBackground;
  asset_id: string;
  version_id: string;
}

export interface InlinePreview {
  preview: PreviewManifest;
  mime: string;
  byte_length: number;
  image_sha256: string;
  data_base64: string;
}

export interface ProcessingStatus {
  previews: string;
  search_index: string;
  derived_paused: boolean;
}

export interface SearchCard {
  asset_id: string;
  version_id: string;
  asset_class: AssetClass;
  title?: string;
  summary?: string;
  series?: string;
  tags: string[];
  relations?: AssetRelation[];
  facts: SearchFacts;
  matched_sequence?: string;
  matched_frame_key?: string;
  result_level?: "frame";
  frame_key?: string;
  sequence?: string;
  frame_index?: number;
  frame_label?: number;
  time_ms?: number;
  reasons: HitReason[];
  processing: ProcessingStatus;
  preview_ref?: PreviewRef;
  inline_preview?: InlinePreview;
}

export interface SearchResult {
  interpretation: SearchInterpretation;
  items: SearchCard[];
  index_generation: number;
  retrieval: {
    modes_used: string[];
    coverage: {
      total_active: number;
      lexical_indexed: number;
      semantic_indexed: number;
      semantic_partial?: number;
      derived_features_indexed: number;
      text_vector_indexed: number;
      visual_vector_indexed: number;
    };
    notes: string[];
  };
  has_more: boolean;
  next_cursor?: string;
  truncated: boolean;
  truncation_reasons: string[];
  suggestions: string[];
}

export interface FacetValue {
  value: string;
  aliases: string[];
  count: number;
}

export interface FacetField {
  name: string;
  value_type: string;
  values: FacetValue[];
  unknown_count: number;
}

export interface FacetsListResult {
  fields: FacetField[];
  index_generation: number;
}

// ---------------------------------------------------------------------------
// Previews and content
// ---------------------------------------------------------------------------

export interface PreviewManifest {
  preview_id: string;
  kind: PreviewKind;
  asset_id: string;
  version_id: string;
  sequence?: string;
  background: PreviewBackground;
  width: number;
  height: number;
  processor: { id: string; version: string };
  frames: PreviewFrame[];
}

export interface PreviewFrame {
  index: number;
  label: number;
  frame_key: string;
  empty: boolean;
  time_ms?: number;
  source_rect: Rect;
  preview_rect: Rect;
  fingerprint: string;
  pixel_sha256: string;
  source_file?: FileRole;
  source_file_ordinal?: number;
  rotated?: boolean;
  trim?: Rect;
  source_size?: Size;
  pivot?: Point;
}

export interface PreviewReadResult {
  preview: PreviewManifest;
  mime: string;
  byte_length: number;
  image_sha256: string;
  data_base64: string;
}

export interface ContentReadResult {
  asset_id: string;
  version_id: string;
  file_role: string;
  ordinal?: number;
  name: string;
  mime: string;
  sha256: string;
  total_size: number;
  offset: number;
  bytes_returned: number;
  truncated: boolean;
  encoding: string;
  data_base64: string;
}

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

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

export interface JobProgress {
  completed: number;
  total: number;
}

export interface JobSummary {
  job_id: string;
  kind: JobKind;
  status: JobStatus;
  created_at: string;
  started_at?: string;
  finished_at?: string;
  attempts: number;
  progress: JobProgress;
  owner: { kind: string; session_id?: string };
  library_visible: boolean;
}

export interface JobsListResult {
  jobs: JobSummary[];
  next_cursor?: string;
  has_more: boolean;
}

export interface ImportCommitJobResult {
  draft_id: string;
  items: {
    index: number;
    source: string;
    ok: boolean;
    asset_id?: string;
    version_id?: string;
    error?: ApiError;
  }[];
  success_count: number;
  failure_count: number;
}

export interface AnalysisUnitError {
  reason: string;
  message: string;
  http_status?: number;
}

export interface AnalysisBatchJobResult {
  task_kind: TaskKind;
  counts: { total: number; succeeded: number; failed: number; waiting: number; reused: number };
  items: {
    asset_id: string;
    version_id: string;
    frame_key?: string;
    unit_id?: string;
    status: "succeeded" | "failed" | "waiting" | "stale" | string;
    wait_reason?: string;
    error?: AnalysisUnitError;
    provider_id?: string;
    model?: string;
  }[];
  items_truncated: boolean;
}

export interface JobView extends JobSummary {
  result?: {
    import_commit?: ImportCommitJobResult;
    analysis_batch?: AnalysisBatchJobResult;
    export_assets?: ExportJobResult;
    save_as?: SaveAsJobResult;
  };
  error?: ApiError;
}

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

// ---------------------------------------------------------------------------
// Approvals (stage 3.2)
// ---------------------------------------------------------------------------

export interface ApprovalPolicy {
  bulk_delete_threshold: number;
  approval_ttl_seconds: number;
  restricted_field_approval: boolean;
  max_pending_per_session: number;
  updated_at?: string;
}

export interface ApprovalRequester {
  kind: ApprovalRequesterKind;
  principal_id: string;
  session_id?: string;
}

export interface ApprovalView {
  approval_id: string;
  action: string;
  status: ApprovalStatus;
  requester: ApprovalRequester;
  target_session_id?: string;
  params: JsonObject;
  payload_digest: string;
  preview_digest: string;
  created_at: string;
  expires_at: string;
  decided_at?: string;
  decided_by?: unknown;
  decision_reason?: string;
  executed_at?: string;
  execution_result?: unknown;
  execution_error?: ApiError;
  revoked_at?: string;
  revoked_reason?: string;
}

export interface ApprovalSummary {
  approval_id: string;
  action: string;
  status: ApprovalStatus;
  requester: ApprovalRequester;
  target_session_id?: string;
  payload_digest: string;
  preview_digest: string;
  created_at: string;
  expires_at: string;
  decided_at?: string;
  decided_by?: unknown;
  decision_reason?: string;
  executed_at?: string;
  revoked_at?: string;
  revoked_reason?: string;
}

export interface ApprovalPolicySetParams {
  bulk_delete_threshold?: number;
  approval_ttl_seconds?: number;
  restricted_field_approval?: boolean;
  max_pending_per_session?: number;
}

export interface ApprovalListParams {
  status?: ApprovalStatus;
  action?: string;
  session_id?: string;
  limit?: number;
  cursor?: string;
}

export interface ApprovalListResult {
  approvals: ApprovalSummary[];
  next_cursor?: string;
  has_more: boolean;
}

export interface ApprovalGetParams {
  approval_id: string;
}

export interface ApprovalDecideParams {
  approval_id: string;
  decision: ApprovalDecision;
  reason?: string;
}

export interface ApprovalExecuteParams {
  approval_id: string;
}

export interface ApprovalRevokeParams {
  approval_id: string;
  reason?: string;
}

export interface ApprovalExecuteResult {
  approval_id: string;
  action: string;
  status: string;
  executed_at: string;
  result: unknown;
}

// ---------------------------------------------------------------------------
// Backup, restore and diagnostics (stage 3.2/3.3)
// ---------------------------------------------------------------------------

export interface BackupCreateParams {
  destination: string;
}

export interface BackupInfo {
  backup_id: string;
  path: string;
  created_at: string;
  library_id: string;
  library_schema_version: number;
  snapshot_sha256: string;
  catalog_sha256: string;
  library_meta_sha256: string;
  blob_count: number;
  blob_bytes: number;
}

export interface BackupIssue {
  code: string;
  detail?: string;
}

export interface BackupVerifyParams {
  path: string;
}

export interface BackupVerifyResult {
  valid: boolean;
  backup_id?: string;
  library_id?: string;
  library_schema_version?: number;
  snapshot_sha256?: string;
  blob_count?: number;
  issues: BackupIssue[];
}

export interface BackupRestoreParams {
  backup_path: string;
  target_path: string;
  expected_snapshot_sha256?: string;
}

export interface RestoreResult {
  library_id: string;
  library_path: string;
  library_schema_version: number;
  backup_id: string;
  snapshot_sha256: string;
  blobs_verified: number;
  sessions_revoked: number;
  derived_cleared: boolean;
  rebuild_required: boolean;
  requires_session_reissue: boolean;
  warnings: string[];
}

export interface RebuildIndexParams {
  scope?: RebuildIndexScope;
}

export interface RebuildIndexResult {
  scope: string;
  cleared_search_documents: number;
  cleared_derived_outputs: number;
  cleared_outbox_entries: number;
  removed_preview_files: number;
  cleared_analysis_units: number;
  cleared_analysis_results: number;
  cleared_analysis_vectors: number;
  scheduled_version_stats: number;
  scheduled_previews: number;
  search_documents_reconcile: boolean;
  index_generation: number;
}

export interface JobDiagnoseServer {
  server_version: string;
  library_id: string;
  library_schema_version: number;
  started_at: string;
  derived_paused: boolean;
  index_paused: boolean;
  index_generation: number;
}

export interface JobDiagnoseQueue {
  kind: string;
  status: string;
  count: number;
  oldest_age_seconds: number;
}

export interface JobDiagnoseItem {
  job_id: string;
  kind: string;
  status: string;
  created_at: string;
  started_at?: string;
  finished_at?: string;
  age_seconds: number;
  stale: boolean;
  attempts: number;
  pending_items: number;
  progress: JobProgress;
  error_reason?: string;
}

export interface JobDiagnoseFinding {
  code: string;
  count: number;
}

export interface DiagnoseJobsParams {
  job_id?: string;
  stale_after_seconds?: number;
  limit?: number;
}

export interface JobDiagnoseResult {
  server: JobDiagnoseServer;
  queues: JobDiagnoseQueue[];
  outbox: { pending: number; oldest_age_seconds: number };
  reconcile: { search_documents_reconcile: boolean };
  registered_kinds: string[];
  jobs_truncated: boolean;
  jobs: JobDiagnoseItem[];
  findings: JobDiagnoseFinding[];
}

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

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

export interface AnalysisSettings {
  timezone: string;
  daily_budget_cents: number;
  max_concurrency: number;
}

export interface AnalysisWindow {
  start_local: string;
  end_local: string;
}

export interface AnalysisPolicy {
  task_kind: TaskKind;
  enabled: boolean;
  trigger: AnalysisTrigger;
  windows?: AnalysisWindow[];
  provider_id?: string | null;
  outbound_authorized: boolean;
}

export interface ProviderInfo {
  provider_id: string;
  kind: string;
  endpoint: string;
  model: string;
  version: string;
  capabilities: string[];
  cost_cents_per_call: number;
  api_key_env?: string;
  enabled: boolean;
  updated_at: string;
}

export interface AnalysisBatchParams {
  task_kind: TaskKind;
  asset_ids?: string[];
  asset_class?: AssetClass;
  collection_id?: string;
  retry_failed?: boolean;
}

export interface AnalysisBatchPreviewResult {
  task_kind: TaskKind;
  eligible_assets: number;
  pending_units: number;
  reusable_units: number;
  restricted_units: number;
  estimated_calls: number;
  estimated_cost_cents: number;
  wait_reason?: string;
  excluded: { asset_id: string; reason: string }[];
}

export interface AnalysisBatchSubmitResult {
  job_id: string;
  task_kind: TaskKind;
  status: JobStatus;
  unit_count: number;
  reused_count: number;
  estimated_cost_cents: number;
}

export interface PartialSequence {
  asset_id: string;
  version_id: string;
  processed_frames: number;
  applicable_frames: number;
  processed_segments?: number;
  applicable_segments?: number;
  frames_seen?: string[];
  coverage_intervals?: {
    start_index: number;
    end_index: number;
    start_frame_key: string;
    end_frame_key: string;
    frame_count: number;
  }[];
}

export interface AnalysisTaskCoverage {
  task_kind: TaskKind;
  covered_assets: number;
  partial_assets: number;
  waiting_assets: number;
  failed_assets: number;
  pending_assets: number;
  waiting: Record<string, number>;
  waiting_derived_paused?: number;
  waiting_task_disabled?: number;
  waiting_outbound_not_authorized?: number;
  waiting_provider_missing?: number;
  waiting_provider_disabled?: number;
  waiting_outside_schedule?: number;
  waiting_budget?: number;
  pending_units?: number;
  running_units?: number;
  units_total: number;
  units_queued: number;
  units_running: number;
  units_succeeded: number;
  units_failed: number;
  units_unknown: number;
  units_skipped: number;
}

export interface AnalysisCoverageResult {
  total_active: number;
  authoritative_descriptions: { covered: number; total: number };
  authoritative_tags: { covered: number; total: number };
  collection_id?: string;
  machine_suggestions: { assets_with_suggestions: number; total: number };
  tasks: AnalysisTaskCoverage[];
  visual_partial_sequences: PartialSequence[];
  ocr_partial_sequences: PartialSequence[];
  semantic_partial_sequences: PartialSequence[];
}

export interface AnalysisUsageEntry {
  job_id?: string;
  task_kind: string;
  asset_id?: string;
  version_id?: string;
  frame_key?: string;
  provider_id: string;
  model: string;
  model_version: string;
  cost_cents: number;
  status: string;
  created_at: string;
  settled_at?: string;
  failure_reason?: string;
}

export interface AnalysisUsageResult {
  day: string;
  timezone: string;
  daily_budget_cents: number;
  spent_cents: number;
  reserved_cents: number;
  remaining_cents: number;
  entries: AnalysisUsageEntry[];
}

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

// ---------------------------------------------------------------------------
// Desktop shell, local preferences and MCP setup (0.2.0)
// ---------------------------------------------------------------------------

export interface RecentLibrary {
  path: string;
  name: string;
  runtime_dir?: string;
  last_opened_at: string;
}

export type McpTransport = "stdio" | "http";

export interface AgentProfile {
  id: string;
  name: string;
  principal_id: string;
  client_preset: string;
  created_at: string;
  transport?: McpTransport;
}

export interface Preferences {
  last_library: string | null;
  last_runtime_dir: string | null;
  recent_libraries: RecentLibrary[];
  agents: AgentProfile[];
  hints: Record<string, boolean>;
}

export type PreferencesPatch = Partial<Preferences>;

export interface DesktopInfo {
  version: string;
  platform?: string;
  mcp_bin: string;
  mcp_bin_exists?: boolean;
  mcp_bin_source?: string;
  default_library_parent?: string;
  default_runtime_dir?: string;
  config_dir?: string;
  config_path?: string;
  home_dir?: string;
  config_paths?: Record<string, string>;
  dsh_config_path?: string;
}

export interface ImportUploadFile {
  path: string;
  size_bytes: number;
  sha256?: string;
  name?: string;
}

export interface ImportUploadBatch {
  upload_id: string;
  expires_at?: string;
  files: ImportUploadFile[];
}

export interface ImportUploadResult {
  batches: ImportUploadBatch[];
}

export interface McpConfigInstallResult {
  config_path: string;
  changed: boolean;
  created: boolean;
  backup_path?: string;
  written?: boolean;
}

export interface McpConfigPreviewResult {
  config_path: string;
  merged_text: string;
  changed: boolean;
  created: boolean;
}

export interface McpHttpEndpoint {
  running: boolean;
  principal_id: string;
  listen: string;
  url: string;
  token: string;
  pid: number;
}

// ---------------------------------------------------------------------------
// Conflict decisions (contract §8.70)
// ---------------------------------------------------------------------------

export type ConflictDecisionKind = "metadata" | "frame_structure";

export interface ConflictDecisionView {
  decision_id: string;
  asset_id: string;
  kind: ConflictDecisionKind;
  base_ref: string;
  expected_ref: string;
  result_ref?: string;
  choices: JsonObject[];
  actor: JsonObject;
  created_at: string;
  detail: JsonObject;
}

export interface ConflictDecisionListParams {
  asset_id?: string;
  kind?: ConflictDecisionKind;
  limit?: number;
  cursor?: string;
}

export interface ConflictDecisionListResult {
  decisions: ConflictDecisionView[];
  has_more: boolean;
  next_cursor?: string;
}
