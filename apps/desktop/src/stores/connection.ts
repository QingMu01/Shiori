/**
 * Connection to a Core runtime. The window only stores which runtime directory
 * it is attached to and the server info Core returned; the admin token and
 * socket live in the Rust bridge.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import {
  normalizeError,
  onTransportFailure,
  transportKind,
  type CoreStartResult,
  type CoreStopResult,
} from "../core/transport.ts";
import type { AdminServerInfo, ApiError } from "../core/types.ts";

export type ConnectionStatus = "idle" | "connecting" | "connected" | "degraded";

export interface ConnectionState {
  status: ConnectionStatus;
  transport: typeof transportKind;
  runtimeDir: string;
  server: AdminServerInfo | null;
  error: ApiError | null;
  /** Bumped on every successful (re)connect; work started in an older epoch is stale. */
  epoch: number;
}

export const connection = reactive<ConnectionState>({
  status: "idle",
  transport: transportKind,
  runtimeDir: "",
  server: null,
  error: null,
  epoch: 0,
});

/** Mirrors `resolve_runtime_dir` in the Rust bridge so the guidance stays true. */
export const RUNTIME_DIR_RULES = [
  "调用时传入的运行时目录",
  "环境变量 SHIORI_RUNTIME_DIR",
  "Linux/macOS：$XDG_RUNTIME_DIR/shiori，未设置时为 /tmp/shiori-<uid>",
  "Windows：%LOCALAPPDATA%\\Shiori\\runtime，未设置时为系统临时目录下的 shiori-runtime",
];

let attempt = 0;

export async function connect(runtimeDir?: string): Promise<boolean> {
  const current = ++attempt;
  connection.status = "connecting";
  connection.error = null;
  try {
    const result = await api.connect(runtimeDir);
    if (current !== attempt) return false;
    connection.runtimeDir = result.runtime_dir;
    connection.server = result.server;
    connection.status = "connected";
    connection.epoch += 1;
    return true;
  } catch (error) {
    if (current !== attempt) return false;
    connection.error = normalizeError(error);
    connection.status = connection.server ? "degraded" : "idle";
    return false;
  }
}

export async function disconnect(): Promise<void> {
  attempt += 1;
  try {
    await api.disconnect();
  } finally {
    connection.status = "idle";
    connection.server = null;
    connection.error = null;
  }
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
    if (current === attempt) {
      connection.runtimeDir = result.runtime_dir;
      connection.server = result.server;
      connection.status = "connected";
      connection.epoch += 1;
    }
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
    if (current === attempt) {
      connection.runtimeDir = result.runtime_dir;
      connection.server = result.server;
      connection.status = "connected";
      connection.epoch += 1;
    }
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
