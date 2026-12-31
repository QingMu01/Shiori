// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

export type AssetClass =
  | "static_image"
  | "frame_sequence"
  | "document"
  | "timed_media"
  | "model"
  | "bundle"
  | "opaque";
export type FrameStructureMode = "single" | "grid" | "explicit" | "files";
export type FileRole =
  | "primary"
  | "attachment"
  | "atlas_metadata"
  | "texture"
  | "skeleton"
  | "other"
  | "manifest"
  | "subtitle"
  | "model"
  | "material"
  | "animation"
  | "motion"
  | "expression";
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
