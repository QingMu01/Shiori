/**
 * Connection to a Core runtime and the library boot flow. The window only
 * stores which runtime directory it is attached to and the server info Core
 * returned; the admin token and socket live in the Rust bridge.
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
  /** Bumped on every successful (re)connect; work started in an older epoch is stale. */
  epoch: number;
  bootState: BootState;
  bootError: ApiError | null;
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

function applyConnected(runtimeDir: string, server: AdminServerInfo, libraryPath?: string): void {
  connection.runtimeDir = runtimeDir;
  connection.server = server;
  connection.status = "connected";
  connection.error = null;
  connection.bootState = "ready";
  connection.bootError = null;
  connection.epoch += 1;
  recordConnectedLibrary(libraryPath ?? server.library_path, runtimeDir);
}

export async function connect(runtimeDir?: string): Promise<boolean> {
  const current = ++attempt;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.connect(runtimeDir);
    if (current !== attempt) return false;
    applyConnected(result.runtime_dir, result.server);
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

/** Stop the connected Core through the bridge's `admin.shutdown` flow. */
export async function stopCore(): Promise<CoreStopResult> {
  let result: CoreStopResult;
  try {
    result = await api.stopCore();
  } catch (error) {
    throw normalizeError(error);
  }
  attempt += 1;
  connection.runtimeDir = result.runtime_dir;
  connection.server = null;
  connection.status = "idle";
  connection.error = null;
  connection.bootState = "ready";
  connection.bootError = null;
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
): Promise<CoreStartResult> {
  const current = ++attempt;
  const previousStatus = connection.status;
  const hadServer = connection.server !== null;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.restartCore(libraryDir, runtimeDir);
    if (current === attempt) applyConnected(result.runtime_dir, result.server, result.library_dir);
    return result;
  } catch (error) {
    const apiError = normalizeError(error);
    if (current === attempt) {
      if (apiError.details.stopped === true) {
        connection.server = null;
        connection.status = "idle";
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
      applyConnected(result.runtime_dir, result.server, result.library_dir || path.trim());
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
 * Stop the current Core (if attached) and start the target library. Failures
 * after stopping surface as boot errors so the welcome page can offer retry.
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
    if (connection.server) await stopCore();
    connection.bootState = "booting";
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
 * Startup flow: load local preferences, attach to the last running runtime,
 * then open/start the last library if needed. With no saved library, boot
 * finishes ready with `connection.server === null` so WelcomeView is shown.
 */
export function boot(): Promise<void> {
  if (bootPromise) return bootPromise;
  const run = (async () => {
    connection.bootState = "booting";
    connection.bootError = null;
    await loadPreferences();
    const lastLibrary = preferences.last_library?.trim() || "";
    const lastRuntime = preferences.last_runtime_dir?.trim() || "";
    const connected = await connect(lastRuntime || undefined);
    if (connected) return;
    if (lastLibrary) {
      try {
        await openLibrary(lastLibrary);
        return;
      } catch (error) {
        const apiError = normalizeError(error);
        connection.bootState = "error";
        connection.bootError = apiError;
        connection.error = apiError;
        connection.server = null;
        connection.status = "idle";
        return;
      }
    }
    connection.bootState = "ready";
    connection.bootError = null;
    connection.error = null;
    connection.server = null;
    connection.status = "idle";
  })();
  bootPromise = run.finally(() => {
    bootPromise = null;
  });
  return bootPromise;
}

// --- derived display helpers ------------------------------------------------

export const libraryPath = computed(() => connection.server?.library_path?.trim() || "");

export const libraryDisplayName = computed(() => {
  const path = libraryPath.value || preferences.last_library?.trim() || "";
  if (!path) return "素材库";
  return libraryNameFromPath(path);
});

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
