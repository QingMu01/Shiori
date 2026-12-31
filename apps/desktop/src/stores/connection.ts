/**
 * Connection to Core runtimes and library boot flow (0.4.0 multi-core aware).
 *
 * The window stores which runtime/library context it displays and the server
 * info Core returned; admin tokens and sockets live in the Rust bridge. A
 * workspace context can stay selected even while its Core is offline, and
 * switching libraries only changes request routing — it never stops other
 * Cores or managed MCP endpoints.
 */

import { computed, reactive } from "vue";

import { api } from "../core/api.ts";
import {
  libraryCreate as desktopLibraryCreate,
  libraryOpen as desktopLibraryOpen,
} from "../core/shell/desktop.ts";
import { libraryNameFromPath } from "../core/library.ts";
import {
  makeError,
  normalizeError,
  onTransportFailure,
  setActiveLibraryId,
  transportKind,
  type CoreStartResult,
  type CoreStopResult,
} from "../core/transport.ts";
import type { AdminServerInfo, ApiError } from "../core/types/index.ts";
import { loadPreferences, preferences, recordRecentLibrary } from "./preferences.ts";

export type ConnectionStatus = "idle" | "connecting" | "connected" | "degraded";
export type BootState = "idle" | "booting" | "ready" | "error";

export interface ConnectionState {
  status: ConnectionStatus;
  transport: typeof transportKind;
  runtimeDir: string;
  server: AdminServerInfo | null;
  error: ApiError | null;
  /** Bumped on every (re)connect/context switch; older work is stale. */
  epoch: number;
  bootState: BootState;
  bootError: ApiError | null;
  /** Active workspace context (null in legacy single-library mode). */
  workspaceId: string | null;
  activeLibraryId: string | null;
  activeLibraryAlias: string | null;
  activeLibraryName: string | null;
  activeLibraryDir: string | null;
}

export const connection = reactive<ConnectionState>({
  status: "idle",
  transport: transportKind,
  runtimeDir: "",
  server: null,
  error: null,
  epoch: 0,
  bootState: "idle",
  bootError: null,
  workspaceId: null,
  activeLibraryId: null,
  activeLibraryAlias: null,
  activeLibraryName: null,
  activeLibraryDir: null,
});

/** Mirrors `resolve_runtime_dir` in the Rust bridge so the guidance stays true. */
export const RUNTIME_DIR_RULES = [
  "调用时传入的运行时目录",
  "环境变量 SHIORI_RUNTIME_DIR",
  "Linux/macOS：$XDG_RUNTIME_DIR/shiori；未设置时 Linux 若 /run/user/<uid> 存在则使用 /run/user/<uid>/shiori，否则 /tmp/shiori-<uid>",
  "Windows：%LOCALAPPDATA%\\Shiori\\runtime，未设置时为系统临时目录下的 shiori-runtime",
];

let attempt = 0;
let bootPromise: Promise<void> | null = null;

function recordConnectedLibrary(libraryPath: string | undefined, runtimeDir: string): void {
  const path = libraryPath?.trim();
  if (!path) return;
  void recordRecentLibrary(path, undefined, runtimeDir);
}

function setTransportLibrary(libraryId: string | null | undefined): void {
  setActiveLibraryId(libraryId);
}

export interface ActiveContext {
  workspaceId: string | null;
  libraryId: string | null;
  libraryAlias?: string | null;
  libraryName?: string | null;
  libraryDir?: string | null;
}

/**
 * Begins switching the UI context to a workspace/library. Requests route to
 * the new library immediately; the previous Core keeps running.
 */
export function prepareContext(context: ActiveContext): void {
  const workspaceId = context.workspaceId?.trim() || null;
  const libraryId = context.libraryId?.trim() || null;
  const changed =
    connection.workspaceId !== workspaceId || connection.activeLibraryId !== libraryId;
  connection.workspaceId = workspaceId;
  connection.activeLibraryId = libraryId;
  connection.activeLibraryAlias = context.libraryAlias?.trim() || null;
  connection.activeLibraryName = context.libraryName?.trim() || null;
  connection.activeLibraryDir = context.libraryDir?.trim() || null;
  setTransportLibrary(libraryId);
  if (changed) {
    connection.server = null;
    connection.runtimeDir = "";
    connection.error = null;
    connection.status = "connecting";
    connection.epoch += 1;
  }
}

/** Applies a successful `core_start`/`core_connect` result to the active context. */
export function applyStartResult(result: CoreStartResult): void {
  const serverLibraryId = result.server.server.library_id;
  if (!connection.activeLibraryId && serverLibraryId) {
    connection.activeLibraryId = serverLibraryId;
  }
  setTransportLibrary(connection.activeLibraryId ?? serverLibraryId);
  connection.runtimeDir = result.runtime_dir;
  connection.server = result.server;
  connection.status = "connected";
  connection.error = null;
  connection.bootState = "ready";
  connection.bootError = null;
  connection.activeLibraryDir = result.library_dir || result.server.library_path || connection.activeLibraryDir;
  connection.epoch += 1;
  recordConnectedLibrary(result.library_dir || result.server.library_path, result.runtime_dir);
}

/** Marks the active workspace library offline while keeping its context. */
export function markContextOffline(error: ApiError | null, libraryId?: string | null): void {
  if (libraryId !== undefined && libraryId !== null) {
    connection.activeLibraryId = libraryId;
    setTransportLibrary(libraryId);
  }
  connection.server = null;
  connection.runtimeDir = "";
  connection.status = "degraded";
  connection.error = error;
  connection.bootState = "ready";
}

export function clearContext(): void {
  connection.workspaceId = null;
  connection.activeLibraryId = null;
  connection.activeLibraryAlias = null;
  connection.activeLibraryName = null;
  connection.activeLibraryDir = null;
  connection.server = null;
  connection.runtimeDir = "";
  connection.status = "idle";
  connection.error = null;
  setTransportLibrary(null);
}

function applyConnected(
  runtimeDir: string,
  server: AdminServerInfo,
  libraryPath?: string,
  libraryId?: string | null,
): void {
  connection.runtimeDir = runtimeDir;
  connection.server = server;
  connection.status = "connected";
  connection.error = null;
  connection.bootState = "ready";
  connection.bootError = null;
  connection.epoch += 1;
  const resolvedId = libraryId?.trim() || server.server.library_id;
  connection.activeLibraryId = resolvedId || null;
  connection.activeLibraryDir = libraryPath?.trim() || server.library_path || null;
  connection.workspaceId = null;
  connection.activeLibraryAlias = null;
  connection.activeLibraryName = null;
  setTransportLibrary(resolvedId || null);
  recordConnectedLibrary(libraryPath ?? server.library_path, runtimeDir);
}

export async function connect(runtimeDir?: string): Promise<boolean> {
  const current = ++attempt;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.connect(runtimeDir);
    if (current !== attempt) return false;
    applyConnected(result.runtime_dir, result.server, undefined, result.library_id);
    return true;
  } catch (error) {
    if (current !== attempt) return false;
    connection.error = normalizeError(error);
    connection.status = connection.server ? "degraded" : "idle";
    return false;
  }
}

/** Wrapper used by the welcome/advanced connect flow. */
export function connectRunning(runtimeDir?: string): Promise<boolean> {
  return connect(runtimeDir);
}

export async function disconnect(): Promise<void> {
  attempt += 1;
  try {
    await api.disconnect();
  } finally {
    connection.status = "idle";
    connection.server = null;
    connection.error = null;
    connection.bootState = "ready";
    connection.bootError = null;
    connection.runtimeDir = "";
    setTransportLibrary(connection.activeLibraryId);
  }
}

export function disconnectCore(): Promise<void> {
  return disconnect();
}

/**
 * Start a standalone Core process from the desktop shell. On success the
 * server info returned by the new process attaches the window directly; on
 * failure the caller receives the normalized Core/bridge error.
 */
export async function startCore(libraryDir: string, runtimeDir?: string): Promise<CoreStartResult> {
  const current = ++attempt;
  const previousStatus = connection.status;
  const hadServer = connection.server !== null;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.startCore(libraryDir, runtimeDir);
    if (current === attempt) applyConnected(result.runtime_dir, result.server, result.library_dir);
    return result;
  } catch (error) {
    if (current === attempt) {
      if (hadServer) {
        connection.status = previousStatus === "degraded" ? "degraded" : "connected";
      } else {
        connection.status = "idle";
      }
    }
    throw normalizeError(error);
  }
}

/**
 * Stop one Core through the bridge's `admin.shutdown` flow. Without a library
 * id this targets the currently routed Core. Other Cores stay running.
 */
export async function stopCore(libraryId?: string): Promise<CoreStopResult> {
  let result: CoreStopResult;
  try {
    result = await api.stopCore(libraryId);
  } catch (error) {
    throw normalizeError(error);
  }
  attempt += 1;
  const stoppedActive =
    !libraryId || !connection.activeLibraryId || libraryId.trim() === connection.activeLibraryId;
  if (stoppedActive) {
    connection.runtimeDir = result.runtime_dir;
    connection.server = null;
    connection.status = connection.workspaceId ? "degraded" : "idle";
    connection.error = null;
    if (!connection.workspaceId) {
      connection.activeLibraryId = null;
      setTransportLibrary(null);
    }
  }
  return result;
}

/**
 * Restart the connected Core. If the old Core stopped but the replacement did
 * not become ready, the bridge reports `details.stopped === true`; the store
 * then drops the stale connection so the gate can show the failure and let the
 * user start again.
 */
export async function restartCore(
  libraryDir?: string,
  runtimeDir?: string,
  libraryId?: string,
): Promise<CoreStartResult> {
  const current = ++attempt;
  const previousStatus = connection.status;
  const hadServer = connection.server !== null;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.restartCore(libraryDir, runtimeDir, libraryId);
    if (current === attempt) applyConnected(result.runtime_dir, result.server, result.library_dir, libraryId);
    return result;
  } catch (error) {
    const apiError = normalizeError(error);
    if (current === attempt) {
      if (apiError.details.stopped === true) {
        connection.server = null;
        connection.status = connection.workspaceId ? "degraded" : "idle";
        connection.error = apiError;
      } else if (hadServer) {
        connection.status = previousStatus === "degraded" ? "degraded" : "connected";
      } else {
        connection.status = "idle";
      }
    }
    throw apiError;
  }
}

// --- library lifecycle (managed runtime directory) --------------------------

async function openOrCreate(
  command: "open" | "create",
  path: string,
): Promise<CoreStartResult> {
  const current = ++attempt;
  const previousStatus = connection.status;
  const hadServer = connection.server !== null;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result =
      command === "open" ? await desktopLibraryOpen(path) : await desktopLibraryCreate(path);
    if (current === attempt) {
      applyConnected(
        result.runtime_dir,
        result.server,
        result.library_dir || path.trim(),
        result.server.server.library_id,
      );
    }
    return result;
  } catch (error) {
    const apiError = normalizeError(error);
    if (current === attempt) {
      if (hadServer) {
        connection.status = previousStatus === "degraded" ? "degraded" : "connected";
      } else {
        connection.status = "idle";
      }
    }
    throw apiError;
  }
}

export function openLibrary(path: string): Promise<CoreStartResult> {
  return openOrCreate("open", path);
}

export function createLibrary(path: string): Promise<CoreStartResult> {
  return openOrCreate("create", path);
}

/**
 * Switches the legacy single-library view to the target library without
 * stopping any other Core; the bridge starts or adopts the target Core.
 */
export async function switchLibrary(path: string): Promise<CoreStartResult> {
  const target = path.trim();
  if (!target) {
    throw makeError("invalid_request", "请选择素材库目录。", {
      field: "path",
      reason: "missing_field",
    });
  }
  connection.bootState = "booting";
  connection.bootError = null;
  try {
    return await openLibrary(target);
  } catch (error) {
    const apiError = normalizeError(error);
    if (!connection.server) {
      connection.bootState = "error";
      connection.bootError = apiError;
      connection.error = apiError;
      connection.status = "idle";
    }
    throw apiError;
  }
}

/**
 * Startup flow: load preferences and delegate to the workspace-aware context
 * boot (last workspace first, then legacy last library).
 */
export function boot(): Promise<void> {
  if (bootPromise) return bootPromise;
  const run = (async () => {
    connection.bootState = "booting";
    connection.bootError = null;
    await loadPreferences();
    const { bootContext } = await import("./workspace.ts");
    await bootContext();
  })();
  bootPromise = run.finally(() => {
    bootPromise = null;
  });
  return bootPromise;
}

// --- derived display helpers ------------------------------------------------

export const libraryPath = computed(
  () =>
    connection.server?.library_path?.trim() ||
    connection.activeLibraryDir?.trim() ||
    preferences.last_library?.trim() ||
    "",
);

export const libraryDisplayName = computed(() => {
  const name = connection.activeLibraryName?.trim();
  if (name) return name;
  const alias = connection.activeLibraryAlias?.trim();
  if (alias) return alias;
  const path = libraryPath.value;
  if (!path) return "素材库";
  return libraryNameFromPath(path);
});

/** Workspace context selected but its active library's Core is not reachable. */
export const workspaceLibraryOffline = computed(
  () =>
    connection.workspaceId !== null &&
    connection.activeLibraryId !== null &&
    connection.server === null &&
    connection.status !== "connecting",
);

/**
 * A transport failure means the admin socket is gone (Core stopped or the
 * runtime directory changed). Views stay mounted so their unsaved edits
 * survive; the shell shows a reconnect banner instead.
 */
onTransportFailure((error) => {
  if (connection.status === "connected") {
    connection.status = "degraded";
    connection.error = error;
  }
});
