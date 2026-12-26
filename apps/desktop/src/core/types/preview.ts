import type { Point, Rect, Size } from "./assets.ts";
import type { FileRole, PreviewBackground, PreviewKind } from "./enums.ts";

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
