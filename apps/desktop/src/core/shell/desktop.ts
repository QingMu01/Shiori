/**
 * Typed wrappers for desktop-only Tauri commands: native dialogs, local
 * preferences, library opening/creation, controlled import uploads and MCP
 * config installation. Browser dev-bridge mode has no access to local files;
 * those calls degrade to localStorage preferences, null pickers or a
 * structured `desktop_unavailable` / `lifecycle_unavailable` error.
 */

import type { McpServerConfigEntry } from "../agents/mcpConfig.ts";
import {
  PREFERENCES_STORAGE_KEY,
  normalizePreferences,
} from "./preferences.ts";
import {
  desktopInvoke,
  desktopTransportAvailable,
  desktopUnavailableError,
  lifecycleTransportError,
  makeError,
  transportKind,
  type CoreStartResult,
} from "../transport.ts";
import type {
  DesktopInfo,
  ImportUploadResult,
  McpConfigInstallResult,
  McpConfigPreviewResult,
  McpHttpEndpoint,
  Placement,
  Preferences,
} from "../types/index.ts";

export function isDesktopAvailable(): boolean {
  return desktopTransportAvailable();
}

// --- local preferences ------------------------------------------------------

function readLocalPreferences(): unknown {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(PREFERENCES_STORAGE_KEY);
    if (!raw) return null;
    return JSON.parse(raw) as unknown;
  } catch {
    return null;
  }
}

function writeLocalPreferences(preferences: Preferences): void {
  try {
    if (typeof localStorage === "undefined") return;
    localStorage.setItem(PREFERENCES_STORAGE_KEY, JSON.stringify(preferences));
  } catch {
    // Storage can be unavailable or full; in-memory state stays usable.
  }
}

export async function loadPreferences(): Promise<Preferences> {
  if (isDesktopAvailable()) {
    const raw = await desktopInvoke<unknown>("desktop_preferences_get");
    return normalizePreferences(raw);
  }
  return normalizePreferences(readLocalPreferences());
}

export async function savePreferences(preferences: Preferences): Promise<Preferences> {
  const normalized = normalizePreferences(preferences);
  if (isDesktopAvailable()) {
    const raw = await desktopInvoke<unknown>("desktop_preferences_save", { preferences: normalized });
    return normalizePreferences(raw);
  }
  writeLocalPreferences(normalized);
  return normalized;
}

// --- desktop info -----------------------------------------------------------

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function normalizeDesktopInfo(value: unknown): DesktopInfo {
  const raw = asRecord(value) ?? {};
  const info: DesktopInfo = {
    version: text(raw.version) ?? text(raw.app_version) ?? text(raw.desktop_version) ?? "",
    mcp_bin:
      text(raw.mcp_bin) ??
      text(raw.mcpBin) ??
      text(raw.mcp_path) ??
      text(raw.mcp_bin_path) ??
      "",
  };
  const platform = text(raw.platform);
  if (platform) info.platform = platform;
  if (typeof raw.mcp_bin_exists === "boolean") info.mcp_bin_exists = raw.mcp_bin_exists;
  const source = text(raw.mcp_bin_source);
  if (source) info.mcp_bin_source = source;
  const parent =
    text(raw.default_library_parent) ??
    text(raw.defaultLibraryParent) ??
    text(raw.default_library_dir) ??
    text(raw.library_parent);
  if (parent) info.default_library_parent = parent;
  const defaultRuntimeDir =
    text(raw.default_runtime_dir) ?? text(raw.defaultRuntimeDir);
  if (defaultRuntimeDir) info.default_runtime_dir = defaultRuntimeDir;
  const configDir = text(raw.config_dir) ?? text(raw.configDir);
  if (configDir) info.config_dir = configDir;
  const configPath = text(raw.config_path) ?? text(raw.configPath);
  if (configPath) info.config_path = configPath;
  const homeDir = text(raw.home_dir) ?? text(raw.homeDir);
  if (homeDir) info.home_dir = homeDir;
  const dshConfigPath = text(raw.dsh_config_path) ?? text(raw.dshConfigPath);
  if (dshConfigPath) info.dsh_config_path = dshConfigPath;
  const hubDir = text(raw.hub_dir) ?? text(raw.hubDir);
  if (hubDir) info.hub_dir = hubDir;
  const configPaths = asRecord(raw.config_paths ?? raw.configPaths);
  if (configPaths) {
    const paths: Record<string, string> = {};
    for (const [key, entry] of Object.entries(configPaths)) {
      const resolved = text(entry);
      if (resolved) paths[key] = resolved;
    }
    info.config_paths = paths;
  }
  return info;
}

export async function desktopInfo(): Promise<DesktopInfo> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能读取桌面信息；请使用桌面应用。");
  }
  return normalizeDesktopInfo(await desktopInvoke<unknown>("desktop_info"));
}

// --- native dialogs ---------------------------------------------------------

export interface PickDirectoryOptions {
  title?: string;
  startDir?: string;
}

export interface PickFilesOptions {
  title?: string;
  extensions?: string[];
}

export interface PickFileOptions {
  title?: string;
  extensions?: string[];
}

export interface SaveTextFileOptions {
  defaultName: string;
  contents: string;
  extensions?: string[];
}

export async function pickDirectory(options: PickDirectoryOptions = {}): Promise<string | null> {
  if (!isDesktopAvailable()) return null;
  const result = await desktopInvoke<string | null>("desktop_pick_directory", {
    title: options.title ?? null,
    startDir: options.startDir ?? null,
  });
  return typeof result === "string" && result.trim() ? result : null;
}

export async function pickFiles(options: PickFilesOptions = {}): Promise<string[]> {
  if (!isDesktopAvailable()) return [];
  const result = await desktopInvoke<unknown>("desktop_pick_files", {
    title: options.title ?? null,
    extensions: options.extensions ?? null,
  });
  return Array.isArray(result) ? result.filter((item): item is string => typeof item === "string") : [];
}

export async function pickFile(options: PickFileOptions = {}): Promise<string | null> {
  if (!isDesktopAvailable()) return null;
  const result = await desktopInvoke<string | null>("desktop_pick_file", {
    title: options.title ?? null,
    extensions: options.extensions ?? null,
  });
  return typeof result === "string" && result.trim() ? result : null;
}

/** Picks an existing JSON config and remembers it as a valid MCP write target. */
export async function pickMcpConfigTarget(options: PickFileOptions = {}): Promise<string | null> {
  if (!isDesktopAvailable()) return null;
  const result = await desktopInvoke<string | null>("desktop_pick_mcp_config", {
    title: options.title ?? null,
  });
  return typeof result === "string" && result.trim() ? result : null;
}

export async function saveTextFile(options: SaveTextFileOptions): Promise<string | null> {
  if (!isDesktopAvailable()) return null;
  const result = await desktopInvoke<string | null>("desktop_save_text_file", {
    defaultName: options.defaultName,
    contents: options.contents,
    extensions: options.extensions ?? null,
  });
  return typeof result === "string" && result.trim() ? result : null;
}

// --- library precheck + start -----------------------------------------------

function requiredPath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed) {
    throw makeError("invalid_request", "请选择素材库目录。", {
      field: "path",
      reason: "missing_field",
    });
  }
  return trimmed;
}

async function invokeLibrary(command: "library_open" | "library_create", path: string): Promise<CoreStartResult> {
  const trimmed = requiredPath(path);
  const unavailable = lifecycleTransportError(transportKind);
  if (unavailable) throw unavailable;
  return desktopInvoke<CoreStartResult>(command, { path: trimmed });
}

export function libraryOpen(path: string): Promise<CoreStartResult> {
  return invokeLibrary("library_open", path);
}

export function libraryCreate(path: string): Promise<CoreStartResult> {
  return invokeLibrary("library_create", path);
}

// --- controlled import uploads ----------------------------------------------

export interface ImportUploadPrepareOptions {
  paths: string[];
  targetPlacement?: Placement;
  libraryId?: string | null;
}

export async function importUploadPrepare(options: ImportUploadPrepareOptions): Promise<ImportUploadResult> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能上传本地文件；请使用桌面应用。");
  }
  return desktopInvoke<ImportUploadResult>("import_upload_prepare", {
    paths: options.paths,
    targetPlacement: options.targetPlacement ?? null,
    libraryId: options.libraryId?.trim() || null,
  });
}

export async function importUploadAbort(libraryId?: string | null): Promise<void> {
  if (!isDesktopAvailable()) return;
  await desktopInvoke<unknown>("import_upload_abort", { libraryId: libraryId?.trim() || null });
}

export async function importUploadCancel(
  uploadId: string,
  libraryId?: string | null,
): Promise<void> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能取消本地导入上传；请使用桌面应用。");
  }
  await desktopInvoke<unknown>("import_upload_cancel", {
    uploadId,
    libraryId: libraryId?.trim() || null,
  });
}

export interface ImportUploadProgress {
  doneBytes: number;
  totalBytes: number;
  stage: string;
  /** Present for multi-library uploads; legacy single-Core events omit it. */
  libraryId?: string;
}

/** Subscribe to upload progress events; returns a no-op unlisten outside Tauri. */
export async function subscribeImportUploadProgress(
  handler: (progress: ImportUploadProgress) => void,
): Promise<() => void> {
  if (!isDesktopAvailable()) return () => undefined;
  try {
    const { listen } = await import("@tauri-apps/api/event");
    return await listen<unknown>("import-upload-progress", (event) => {
      const payload = asRecord(event.payload);
      if (!payload) return;
      const doneBytes = Number(payload.doneBytes ?? payload.done_bytes ?? 0);
      const totalBytes = Number(payload.totalBytes ?? payload.total_bytes ?? 0);
      const stage = typeof payload.stage === "string" ? payload.stage : "";
      const libraryId = text(payload.library_id ?? payload.libraryId);
      handler({
        doneBytes: Number.isFinite(doneBytes) ? doneBytes : 0,
        totalBytes: Number.isFinite(totalBytes) ? totalBytes : 0,
        stage,
        ...(libraryId ? { libraryId } : {}),
      });
    });
  } catch {
    return () => undefined;
  }
}

// --- MCP config installation ------------------------------------------------

export interface McpConfigInstallInput {
  configPath: string;
  entry: McpServerConfigEntry;
  /** mcpServers key to merge; defaults to the legacy `shiori` entry. */
  serverKey?: string;
}

export interface McpConfigInvokePayload {
  configPath: string;
  entry: McpServerConfigEntry;
  serverKey: string;
}

/** Builds the Tauri command payload shared by preview and install. */
export function buildMcpConfigPayload(input: McpConfigInstallInput): McpConfigInvokePayload {
  return {
    configPath: input.configPath.trim(),
    entry: input.entry,
    serverKey: input.serverKey?.trim() || "shiori",
  };
}

function normalizeInstallResult(value: unknown, fallbackPath: string): McpConfigInstallResult {
  const raw = asRecord(value) ?? {};
  const result: McpConfigInstallResult = {
    config_path: text(raw.config_path) ?? text(raw.path) ?? fallbackPath,
    changed: raw.changed === true,
    created: raw.created === true,
  };
  const backup = text(raw.backup_path) ?? text(raw.backupPath);
  if (backup) result.backup_path = backup;
  if (typeof raw.written === "boolean") result.written = raw.written;
  return result;
}

export async function mcpConfigPreview(input: McpConfigInstallInput): Promise<McpConfigPreviewResult> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能预览本地 MCP 配置；请使用桌面应用。");
  }
  const payload = buildMcpConfigPayload(input);
  if (!payload.configPath) {
    throw makeError("invalid_request", "请填写 MCP 配置文件路径。", {
      field: "configPath",
      reason: "missing_field",
    });
  }
  const raw = await desktopInvoke<unknown>("mcp_config_preview", { ...payload });
  const record = asRecord(raw) ?? {};
  return {
    config_path: text(record.config_path) ?? payload.configPath,
    merged_text: typeof record.merged_text === "string" ? record.merged_text : "",
    changed: record.changed === true,
    created: record.created === true,
  };
}

export async function mcpConfigInstall(input: McpConfigInstallInput): Promise<McpConfigInstallResult> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能写入本地 MCP 配置；请使用桌面应用。");
  }
  const payload = buildMcpConfigPayload(input);
  if (!payload.configPath) {
    throw makeError("invalid_request", "请填写 MCP 配置文件路径。", {
      field: "configPath",
      reason: "missing_field",
    });
  }
  const raw = await desktopInvoke<unknown>("mcp_config_install", { ...payload });
  return normalizeInstallResult(raw, payload.configPath);
}

// --- desktop-managed loopback HTTP MCP endpoints ----------------------------

function normalizeMcpHttpEndpoint(
  value: unknown,
  requireToken = true,
): McpHttpEndpoint | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const principalId = text(raw.principal_id) ?? text(raw.principalId);
  const url = text(raw.url);
  const listen = text(raw.listen);
  const token = typeof raw.token === "string" ? raw.token.trim() : "";
  if (!principalId || !url || !listen) return null;
  if (requireToken && !token) return null;
  const pidValue = Number(raw.pid ?? 0);
  const workspaceId = text(raw.workspace_id) ?? text(raw.workspaceId);
  return {
    running: raw.running !== false,
    ...(workspaceId ? { workspace_id: workspaceId } : {}),
    principal_id: principalId,
    listen,
    url,
    token,
    pid: Number.isFinite(pidValue) ? pidValue : 0,
  };
}

export interface McpHttpStartOptions {
  principalId: string;
  displayName?: string;
  clientName?: string;
  workspaceId?: string | null;
}

export async function mcpHttpStart(options: McpHttpStartOptions): Promise<McpHttpEndpoint> {
  if (!isDesktopAvailable()) {
    throw desktopUnavailableError("当前环境不能启动本地 HTTP MCP 服务；请使用桌面应用。");
  }
  const raw = await desktopInvoke<unknown>("mcp_http_start", {
    principalId: options.principalId,
    displayName: options.displayName ?? null,
    clientName: options.clientName ?? null,
    workspaceId: options.workspaceId?.trim() || null,
  });
  const endpoint = normalizeMcpHttpEndpoint(raw);
  if (!endpoint) {
    throw makeError("internal", "MCP HTTP 服务返回了无效的就绪信息。", {
      reason: "mcp_http_ready_invalid",
    });
  }
  return endpoint;
}

export async function mcpHttpStatus(
  principalId: string,
  workspaceId?: string | null,
): Promise<McpHttpEndpoint | null> {
  if (!isDesktopAvailable() || !principalId.trim()) return null;
  const raw = await desktopInvoke<unknown>("mcp_http_status", {
    principalId: principalId.trim(),
    workspaceId: workspaceId?.trim() || null,
  });
  return normalizeMcpHttpEndpoint(raw);
}

export async function mcpHttpStop(
  principalId: string,
  workspaceId?: string | null,
): Promise<void> {
  if (!isDesktopAvailable() || !principalId.trim()) return;
  await desktopInvoke<unknown>("mcp_http_stop", {
    principalId: principalId.trim(),
    workspaceId: workspaceId?.trim() || null,
  });
}

export async function mcpHttpStopPrincipal(principalId: string): Promise<void> {
  if (!isDesktopAvailable() || !principalId.trim()) return;
  await desktopInvoke<unknown>("mcp_http_stop_principal", { principalId: principalId.trim() });
}

export async function mcpHttpStopWorkspace(workspaceId: string): Promise<void> {
  if (!isDesktopAvailable() || !workspaceId.trim()) return;
  await desktopInvoke<unknown>("mcp_http_stop_workspace", { workspaceId: workspaceId.trim() });
}

export async function mcpHttpList(): Promise<McpHttpEndpoint[]> {
  if (!isDesktopAvailable()) return [];
  const raw = await desktopInvoke<unknown>("mcp_http_list");
  if (!Array.isArray(raw)) return [];
  const endpoints: McpHttpEndpoint[] = [];
  for (const item of raw) {
    const endpoint = normalizeMcpHttpEndpoint(item, false);
    if (endpoint) endpoints.push(endpoint);
  }
  return endpoints;
}
