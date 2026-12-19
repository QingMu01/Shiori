/**
 * Connection to a Core runtime. The window only stores which runtime directory
 * it is attached to and the server info Core returned; the admin token and
 * socket live in the Rust bridge.
 */

import { reactive } from "vue";

import { api } from "../core/api.ts";
import { normalizeError, onTransportFailure, transportKind } from "../core/transport.ts";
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
