/**
 * Transport between the window and Core.
 *
 * Inside the Tauri shell every call goes through the Rust commands, which own
 * the method whitelist and the admin connection. In a plain browser under
 * `pnpm dev` with `SHIORI_DEV_BRIDGE=1` the same calls are relayed by the dev
 * bridge in `vite.config.ts`; that bridge is a development aid only and is not
 * part of the desktop build. Anywhere else there is simply no transport.
 *
 * Every request can carry a target `libraryId`. The active UI library context
 * is kept here so business views that do not pass one explicitly still route
 * to the current library while other Cores remain untouched.
 *
 * Errors always surface as Core's `ApiError` shape so views can explain them
 * uniformly.
 */

import { isCoreMethod, type CoreMethod } from "./methods.ts";
import type {
  AdminServerInfo,
  ApiError,
  CoreListResult,
  CoreStatus,
  JsonObject,
  Params,
} from "./types/index.ts";

export type TransportKind = "tauri" | "dev-bridge" | "none";

export interface CoreCall {
  method: CoreMethod;
  params?: Params;
  idempotencyKey?: string;
  /** Explicit target library; `undefined` falls back to the active library. */
  libraryId?: string | null;
}

export interface ConnectResult {
  runtime_dir: string;
  server: AdminServerInfo;
  library_id?: string | null;
}

export interface CoreStartResult {
  library_dir: string;
  runtime_dir: string;
  server: AdminServerInfo;
}

export interface CoreStopResult {
  runtime_dir: string;
  stopped: boolean;
  already_stopped: boolean;
}

export type CoreStartArgs = {
  libraryDir: string | null;
  runtimeDir: string | null;
  libraryId: string | null;
};

export type CoreRestartArgs = {
  libraryDir: string | null;
  runtimeDir: string | null;
  libraryId: string | null;
};

interface RuntimeSignals {
  tauri: boolean;
  dev: boolean;
  devBridge: boolean;
}

const BRIDGE_URL = "/__core";

// `__SHIORI_DEV_BRIDGE__` is injected by vite.config.ts only when the bridge is
// enabled; outside Vite (unit tests) it is simply undeclared.
declare const __SHIORI_DEV_BRIDGE__: boolean;

function readRuntimeSignals(): RuntimeSignals {
  let dev = false;
  try {
    dev = import.meta.env.DEV === true;
  } catch {
    dev = false;
  }
  return {
    tauri: typeof window !== "undefined" && (window as { isTauri?: unknown }).isTauri === true,
    dev,
    devBridge: typeof __SHIORI_DEV_BRIDGE__ !== "undefined" && __SHIORI_DEV_BRIDGE__,
  };
}

export function detectTransport(signals: RuntimeSignals): TransportKind {
  if (signals.tauri) return "tauri";
  if (signals.dev && signals.devBridge) return "dev-bridge";
  return "none";
}

export const transportKind: TransportKind = detectTransport(readRuntimeSignals());

// --- active library context -------------------------------------------------

let activeLibraryId: string | null = null;

function normalizeLibraryId(value: string | null | undefined): string | null {
  const trimmed = (value ?? "").trim();
  return trimmed ? trimmed : null;
}

/** Sets the active library target used by requests that omit an explicit id. */
export function setActiveLibraryId(libraryId: string | null | undefined): void {
  activeLibraryId = normalizeLibraryId(libraryId);
}

export function getActiveLibraryId(): string | null {
  return activeLibraryId;
}

export function resolveCallLibraryId(call: Pick<CoreCall, "libraryId">): string | null {
  if (call.libraryId !== undefined) return normalizeLibraryId(call.libraryId);
  return activeLibraryId;
}

export function makeError(code: string, message: string, details: Params = {}): ApiError {
  return { code, message, retryable: false, details: details as JsonObject };
}

export function isApiError(value: unknown): value is ApiError {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as { code?: unknown; message?: unknown; details?: unknown };
  return (
    typeof candidate.code === "string" &&
    typeof candidate.message === "string" &&
    (candidate.details === undefined || typeof candidate.details === "object")
  );
}

/** Normalize whatever a transport threw into the `ApiError` shape Core uses. */
export function normalizeError(reason: unknown): ApiError {
  if (isApiError(reason)) {
    return { code: reason.code, message: reason.message, retryable: reason.retryable === true, details: (reason.details ?? {}) as JsonObject };
  }
  if (reason instanceof Error) return makeError("internal", reason.message);
  if (typeof reason === "string") return makeError("internal", reason);
  return makeError("internal", "未知错误");
}

export function errorReason(error: ApiError): string | undefined {
  const reason = error.details.reason;
  return typeof reason === "string" ? reason : undefined;
}

/** Core knows the method but this build does not implement it yet. */
export function isCapabilityMissing(error: ApiError): boolean {
  const reason = errorReason(error);
  return (
    (error.code === "internal" && reason === "not_implemented") ||
    (error.code === "invalid_request" && reason === "unknown_method")
  );
}

/** The failure happened before or below Core (socket, token file, no transport). */
export function isTransportError(error: ApiError): boolean {
  return (
    errorReason(error) === "transport_error" ||
    errorReason(error) === "not_connected" ||
    errorReason(error) === "no_transport" ||
    errorReason(error) === "worker_failed"
  );
}

export function newIdempotencyKey(method: string): string {
  const prefix = method.replace(/[^A-Za-z0-9._:-]/g, "_");
  const random =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `ui.${prefix}.${random}`;
}

// --- request assembly ------------------------------------------------------

/** Arguments of the `core_request` Rust command (camelCase, as Tauri expects). */
export function buildInvokeArgs(call: CoreCall): Record<string, unknown> {
  return {
    method: call.method,
    params: call.params ?? {},
    idempotencyKey: call.idempotencyKey ?? null,
    libraryId: resolveCallLibraryId(call),
  };
}

/** Body of the dev bridge endpoint; it speaks the Core wire field names. */
export function buildBridgeBody(call: CoreCall): string {
  const body: Record<string, unknown> = { method: call.method, params: call.params ?? {} };
  if (call.idempotencyKey) body.idempotency_key = call.idempotencyKey;
  const libraryId = resolveCallLibraryId(call);
  if (libraryId) body.library_id = libraryId;
  return JSON.stringify(body);
}

export function buildBridgeRequest(call: CoreCall): { url: string; init: RequestInit } {
  return {
    url: BRIDGE_URL,
    init: {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: buildBridgeBody(call),
    },
  };
}

// --- transports -------------------------------------------------------------

type FailureListener = (error: ApiError) => void;
const failureListeners = new Set<FailureListener>();

/** Lets the connection store react to dropped transports without importing it. */
export function onTransportFailure(listener: FailureListener): () => void {
  failureListeners.add(listener);
  return () => failureListeners.delete(listener);
}

function reportFailure(error: ApiError): void {
  if (!isTransportError(error)) return;
  for (const listener of failureListeners) listener(error);
}

function noTransport(): ApiError {
  return makeError("internal", "不在桌面环境中，且未启用开发联调桥。", { reason: "no_transport" });
}

function checkMethod(method: string): asserts method is CoreMethod {
  if (!isCoreMethod(method)) {
    throw makeError("invalid_request", "该方法不允许从桌面窗口调用。", {
      field: "method",
      reason: "method_not_allowed",
      method,
    });
  }
}

async function tauriInvoke<T>(command: string, args: Record<string, unknown>): Promise<T> {
  // Loaded lazily so unit tests and the browser transport never evaluate the
  // Tauri API module.
  const { invoke } = await import("@tauri-apps/api/core");
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw normalizeError(error);
  }
}

/** Desktop-only commands (dialogs, local preferences, library lifecycle). */
export function desktopTransportAvailable(kind: TransportKind = transportKind): boolean {
  return kind === "tauri";
}

export function desktopUnavailableError(
  message = "当前环境不支持该桌面功能；请使用桌面应用。",
): ApiError {
  return makeError("internal", message, { reason: "desktop_unavailable" });
}

export async function desktopInvoke<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  if (!desktopTransportAvailable()) throw desktopUnavailableError();
  return tauriInvoke<T>(command, args);
}

function envelopeError(envelope: unknown, status: number): ApiError {
  if (typeof envelope === "object" && envelope !== null) {
    const candidate = (envelope as { error?: unknown }).error;
    if (isApiError(candidate)) return normalizeError(candidate);
  }
  return makeError("internal", `开发联调桥返回了 HTTP ${status}。`, { reason: "bridge_unavailable" });
}

async function bridgeRequest<T>(call: CoreCall): Promise<T> {
  const { url, init } = buildBridgeRequest(call);
  let response: Response;
  try {
    response = await fetch(url, init);
  } catch (error) {
    throw makeError("internal", `无法访问开发联调桥：${error instanceof Error ? error.message : String(error)}`, {
      reason: "bridge_unavailable",
    });
  }
  const text = await response.text();
  let envelope: unknown = null;
  try {
    envelope = text ? JSON.parse(text) : null;
  } catch {
    envelope = null;
  }
  const ok = response.ok && typeof envelope === "object" && envelope !== null && (envelope as { ok?: unknown }).ok === true;
  if (!ok) throw envelopeError(envelope, response.status);
  return (envelope as { result: T }).result;
}

export async function coreRequest<T = unknown>(call: CoreCall): Promise<T> {
  checkMethod(call.method);
  try {
    if (transportKind === "tauri") return await tauriInvoke<T>("core_request", buildInvokeArgs(call));
    if (transportKind === "dev-bridge") return await bridgeRequest<T>(call);
    throw noTransport();
  } catch (error) {
    const apiError = normalizeError(error);
    reportFailure(apiError);
    throw apiError;
  }
}

export async function coreConnect(runtimeDir?: string): Promise<ConnectResult> {
  const explicit = runtimeDir?.trim() || null;
  try {
    if (transportKind === "tauri") {
      return await tauriInvoke<ConnectResult>("core_connect", { runtimeDir: explicit });
    }
    if (transportKind === "dev-bridge") {
      // The bridge is stateless; Core reports which runtime directory it owns.
      const server = await coreRequest<AdminServerInfo>({ method: "admin.server.info", params: {} });
      return { runtime_dir: server.runtime_dir, server, library_id: server.server.library_id };
    }
    throw noTransport();
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreDisconnect(): Promise<void> {
  if (transportKind === "tauri") await tauriInvoke<void>("core_disconnect", {});
}

// --- Core process lifecycle -------------------------------------------------
// Starting, stopping and restarting Core spawns or signals a local process.
// Only the Tauri shell can do that; the browser dev bridge relays Core RPC
// calls and cannot manage processes.

export function buildCoreStartArgs(
  libraryDir?: string | null,
  runtimeDir?: string,
  libraryId?: string,
): CoreStartArgs {
  return {
    libraryDir: libraryDir?.trim() || null,
    runtimeDir: runtimeDir?.trim() || null,
    libraryId: libraryId?.trim() || null,
  };
}

export function buildCoreRestartArgs(
  libraryDir?: string,
  runtimeDir?: string,
  libraryId?: string,
): CoreRestartArgs {
  return {
    libraryDir: libraryDir?.trim() || null,
    runtimeDir: runtimeDir?.trim() || null,
    libraryId: libraryId?.trim() || null,
  };
}

export function buildCoreStopArgs(libraryId?: string, runtimeDir?: string): Record<string, unknown> {
  const args: Record<string, unknown> = {};
  const id = libraryId?.trim();
  const runtime = runtimeDir?.trim();
  if (id) args.libraryId = id;
  if (runtime) args.runtimeDir = runtime;
  return args;
}

export function buildCoreStatusArgs(libraryId?: string, runtimeDir?: string): Record<string, unknown> {
  const args: Record<string, unknown> = {};
  const id = libraryId?.trim();
  const runtime = runtimeDir?.trim();
  if (id) args.libraryId = id;
  if (runtime) args.runtimeDir = runtime;
  return args;
}

export function lifecycleTransportError(kind: TransportKind): ApiError | null {
  if (kind === "tauri") return null;
  if (kind === "dev-bridge") {
    return makeError(
      "internal",
      "浏览器联调模式不能启动或停止 Core；请在终端运行 shiori core start/stop，或使用桌面应用。",
      { reason: "lifecycle_unavailable" },
    );
  }
  return noTransport();
}

async function lifecycleInvoke<T>(command: string, args: Record<string, unknown>): Promise<T> {
  const unavailable = lifecycleTransportError(transportKind);
  if (unavailable) throw unavailable;
  return tauriInvoke<T>(command, args);
}

export async function coreStart(libraryDir: string, runtimeDir?: string): Promise<CoreStartResult> {
  try {
    return await lifecycleInvoke<CoreStartResult>(
      "core_start",
      buildCoreStartArgs(libraryDir, runtimeDir),
    );
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreStartByLibrary(libraryId: string): Promise<CoreStartResult> {
  try {
    return await lifecycleInvoke<CoreStartResult>(
      "core_start",
      buildCoreStartArgs(null, undefined, libraryId),
    );
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreStop(libraryId?: string, runtimeDir?: string): Promise<CoreStopResult> {
  try {
    return await lifecycleInvoke<CoreStopResult>("core_stop", buildCoreStopArgs(libraryId, runtimeDir));
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreRestart(
  libraryDir?: string,
  runtimeDir?: string,
  libraryId?: string,
): Promise<CoreStartResult> {
  try {
    return await lifecycleInvoke<CoreStartResult>(
      "core_restart",
      buildCoreRestartArgs(libraryDir, runtimeDir, libraryId),
    );
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreRestartByLibrary(libraryId: string): Promise<CoreStartResult> {
  try {
    return await lifecycleInvoke<CoreStartResult>(
      "core_restart",
      buildCoreRestartArgs(undefined, undefined, libraryId),
    );
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreList(): Promise<CoreListResult> {
  try {
    return await lifecycleInvoke<CoreListResult>("core_list", {});
  } catch (error) {
    throw normalizeError(error);
  }
}

export async function coreStatus(libraryId?: string, runtimeDir?: string): Promise<CoreStatus> {
  try {
    return await lifecycleInvoke<CoreStatus>("core_status", buildCoreStatusArgs(libraryId, runtimeDir));
  } catch (error) {
    throw normalizeError(error);
  }
}
