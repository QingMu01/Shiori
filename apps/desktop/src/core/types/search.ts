import type { AssetRelation } from "./assets.ts";
import type { JsonObject } from "./common.ts";
import type { AssetClass, FrameStructureMode, HitReasonKind, PreviewBackground, PreviewKind } from "./enums.ts";
import type { PreviewManifest } from "./preview.ts";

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
  category?: string;
}

export interface SearchPreviewRequest {
  kind: PreviewKind;
  background?: PreviewBackground;
  inline?: boolean;
  columns?: number;
  max_size?: number;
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
  max_size?: number;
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
  inline_preview_returned?: number;
  inline_preview_omitted?: number;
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
