// ---------------------------------------------------------------------------
// Desktop shell, local preferences and MCP setup (0.2.0 / 0.4.0)
// ---------------------------------------------------------------------------

import type { FileRole } from "./enums.ts";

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
  /** Workspace-bound agent profile; absent for legacy single-library profiles. */
  workspace_id?: string;
}

export interface Preferences {
  version: number;
  last_library: string | null;
  last_runtime_dir: string | null;
  last_workspace: string | null;
  active_library_by_workspace: Record<string, string>;
  recent_libraries: RecentLibrary[];
  agents: AgentProfile[];
  hints: Record<string, boolean>;
  mcp_bin_override?: string | null;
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
  hub_dir?: string;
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
  package_id?: string;
  role?: FileRole;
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
  workspace_id?: string | null;
  principal_id: string;
  listen: string;
  url: string;
  token: string;
  pid: number;
}

// ---------------------------------------------------------------------------
// Multi-core supervision (0.4.0)
// ---------------------------------------------------------------------------

export interface CoreStatus {
  alias?: string | null;
  library_id?: string | null;
  library_dir?: string | null;
  runtime_dir: string;
  online: boolean;
  owned: boolean;
  active: boolean;
  schema_version?: number | null;
  pid?: number | null;
  tenant_id?: string | null;
  error_code?: string | null;
  error?: string | null;
}

export interface CoreListResult {
  active_runtime_dir?: string | null;
  cores: CoreStatus[];
}

// ---------------------------------------------------------------------------
// Hub workspace control layer (0.4.0)
// ---------------------------------------------------------------------------

export interface WorkspaceLibraryRef {
  library_alias: string;
  library_id: string;
}

export interface WorkspaceRecord {
  id: string;
  name: string;
  tenant_id: string;
  libraries: WorkspaceLibraryRef[];
  default_library: string;
  created_at: string;
  updated_at: string;
}

export interface WorkspaceListResult {
  workspaces: WorkspaceRecord[];
}

export interface WorkspaceGetResult {
  workspace: WorkspaceRecord;
}

export interface WorkspaceDeleteResult {
  workspace_id: string;
  deleted: boolean;
}

export interface WorkspaceLibraryStatus {
  alias: string;
  library_id: string;
  name?: string | null;
  default: boolean;
  online: boolean;
  library_path: string;
  runtime_dir: string;
  served_library_id?: string | null;
  schema_version?: number | null;
  server?: unknown;
  matches_registration?: boolean | null;
  error_code?: string | null;
  error?: string | null;
  core_online: boolean;
  core_owned: boolean;
  core_active: boolean;
  core_pid?: number | null;
  core_error_code?: string | null;
}

export interface WorkspaceStatus {
  workspace_id: string;
  name: string;
  tenant_id: string;
  default_library: string;
  libraries: WorkspaceLibraryStatus[];
}

export interface HubLibrary {
  alias: string;
  library_id: string;
  name?: string | null;
  weight: number;
  library_dir: string;
  runtime_dir: string;
  added_at: string;
  online: boolean;
  owned: boolean;
  active: boolean;
  pid?: number | null;
  schema_version?: number | null;
  served_library_id?: string | null;
  matches_registration?: boolean | null;
  error_code?: string | null;
  error?: string | null;
}

export interface HubStatusResult {
  hub_dir: string;
  libraries: HubLibrary[];
  workspaces: WorkspaceRecord[];
}

export interface HubLibraryProbe {
  alias: string;
  library_id: string;
  online: boolean;
  library_path: string;
  runtime_dir: string;
  served_library_id?: string | null;
  schema_version?: number | null;
  matches_registration?: boolean | null;
  error_code?: string | null;
  error?: string | null;
}

export interface HubLibraryProbeListResult {
  libraries: HubLibraryProbe[];
}

export interface LibraryRemoveResult {
  alias: string;
  library_id: string;
  removed: boolean;
}

export interface LibraryRegisterResult {
  library: HubLibrary;
  core: CoreStatus;
}
