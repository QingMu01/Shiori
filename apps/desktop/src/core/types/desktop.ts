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
