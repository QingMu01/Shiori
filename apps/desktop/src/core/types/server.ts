import type { CapabilityTier, PrincipalKind, SessionStatus } from "./enums.ts";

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
