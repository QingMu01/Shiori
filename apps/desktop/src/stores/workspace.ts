/**
 * Workspace (Hub control layer) state and multi-Core actions for the desktop.
 *
 * Workspaces are a navigation/allowlist scope over registered libraries, not a
 * second authority: selecting a library only changes which Core the window
 * targets, and switching never stops other Cores or managed MCP endpoints.
 */

import { computed, reactive } from "vue";

import { api } from "../core/api.ts";
import {
  createWorkspace,
  deleteWorkspace,
  getWorkspace,
  listHubLibraries,
  listWorkspaces,
  probeHubLibrary,
  registerHubLibrary,
  removeHubLibrary,
  updateWorkspace,
  workspaceStatus,
  type HubLibraryRegisterInput,
  type WorkspaceCreateInput,
  type WorkspaceUpdateInput,
} from "../core/shell/hub.ts";
import {
  normalizeError,
  type CoreStartResult,
} from "../core/transport.ts";
import type {
  ApiError,
  CoreStatus,
  HubLibrary,
  HubLibraryProbeListResult,
  WorkspaceRecord,
  WorkspaceStatus,
} from "../core/types/index.ts";
import {
  resolveActiveWorkspaceLibrary,
  workspaceLibraryChoices,
  workspaceLibraryLabel,
  type WorkspaceLibraryChoice,
} from "../core/workspace.ts";
import {
  activateAttentionLibrary,
  resetAttention,
  startAttention,
  stopAttention,
} from "./attention.ts";
import { activateCollectionsLibrary, loadCollections, resetCollections } from "./collections.ts";
import {
  applyStartResult,
  clearContext,
  connection,
  connect,
  markContextOffline,
  openLibrary,
  prepareContext,
  restartCore,
  stopCore,
} from "./connection.ts";
import {
  activateEventsLibrary,
  dropLibraryEvents,
  latestEventSeq,
  stopEvents,
} from "./events.ts";
import { activateFacetsLibrary, loadFacets, resetFacets } from "./facets.ts";
import { resetPreviewCache } from "./previews.ts";
import {
  clearWorkspacePreferences,
  loadPreferences,
  preferences,
  setActiveLibraryForWorkspace,
  setLastWorkspace,
} from "./preferences.ts";

export interface WorkspaceStoreState {
  workspaces: WorkspaceRecord[];
  libraries: HubLibrary[];
  hubDir: string;
  activeWorkspaceId: string | null;
  activeLibraryId: string | null;
  status: WorkspaceStatus | null;
  cores: CoreStatus[];
  loading: boolean;
  loaded: boolean;
  error: ApiError | null;
  statusError: ApiError | null;
  coreError: ApiError | null;
}

export const workspace = reactive<WorkspaceStoreState>({
  workspaces: [],
  libraries: [],
  hubDir: "",
  activeWorkspaceId: null,
  activeLibraryId: null,
  status: null,
  cores: [],
  loading: false,
  loaded: false,
  error: null,
  statusError: null,
  coreError: null,
});

let loadSequence = 0;
let statusSequence = 0;
let coreSequence = 0;

export const activeWorkspace = computed<WorkspaceRecord | null>(
  () => workspace.workspaces.find((item) => item.id === workspace.activeWorkspaceId) ?? null,
);

export const workspaceMembers = computed(() =>
  workspaceLibraryChoices(activeWorkspace.value, workspace.status),
);

export const activeWorkspaceLibrary = computed(() => {
  const members = workspaceMembers.value;
  const id = workspace.activeLibraryId ?? connection.activeLibraryId;
  if (!id) return null;
  return (
    members.find((member) => member.library_id === id || member.alias === id) ??
    members.find((member) => member.default) ??
    null
  );
});

export const activeLibraryLabel = computed(() =>
  workspace.activeWorkspaceId ? workspaceLibraryLabel(activeWorkspaceLibrary.value) : "",
);

export function findWorkspace(workspaceId: string): WorkspaceRecord | null {
  return workspace.workspaces.find((item) => item.id === workspaceId) ?? null;
}

// --- runtime store activation -------------------------------------------------

/**
 * Switches per-library caches, event cursor and attention counters to the given
 * library and starts its event loop. Other libraries' cached state is kept.
 */
export function activateRuntimeForLibrary(libraryId: string | null | undefined, fromSeq?: number): void {
  const target = libraryId?.trim() || null;
  activateFacetsLibrary(target);
  activateCollectionsLibrary(target);
  activateAttentionLibrary(target);
  if (fromSeq === undefined) {
    void activateEventsForLibrary(target);
  } else {
    activateEventsLibrary(target, fromSeq);
  }
  void loadCollections(false, target ?? undefined);
  void loadFacets(false, target ?? undefined);
  startAttention(target ?? undefined);
}

async function activateEventsForLibrary(libraryId: string | null): Promise<void> {
  const seq = await latestEventSeq(libraryId).catch(() => 0);
  if ((connection.activeLibraryId ?? null) !== libraryId) return;
  activateEventsLibrary(libraryId, seq);
}

/** Stops per-library loops when the active context disconnects. */
export function deactivateRuntimeStores(): void {
  stopEvents();
  stopAttention();
}

/** Clears all cached state for one removed library without touching others. */
export function clearLibraryCaches(libraryId: string | null | undefined): void {
  if (!libraryId?.trim()) return;
  resetFacets(libraryId);
  resetCollections(libraryId);
  resetAttention(libraryId);
  resetPreviewCache(libraryId);
  dropLibraryEvents(libraryId);
}

// --- loading ------------------------------------------------------------------

export async function refreshWorkspaces(): Promise<boolean> {
  const current = ++loadSequence;
  workspace.loading = true;
  workspace.error = null;
  try {
    const [listed, status] = await Promise.all([listWorkspaces(), listHubLibraries()]);
    if (current !== loadSequence) return false;
    workspace.workspaces = listed.workspaces;
    workspace.libraries = status.libraries;
    workspace.hubDir = status.hub_dir;
    workspace.loaded = true;
    return true;
  } catch (error) {
    if (current !== loadSequence) return false;
    workspace.error = normalizeError(error);
    workspace.loaded = true;
    return false;
  } finally {
    if (current === loadSequence) workspace.loading = false;
  }
}

export async function refreshCoreList(): Promise<void> {
  const current = ++coreSequence;
  workspace.coreError = null;
  try {
    const result = await api.coreList();
    if (current !== coreSequence) return;
    workspace.cores = result.cores;
  } catch (error) {
    if (current !== coreSequence) return;
    workspace.coreError = normalizeError(error);
  }
}

export async function refreshWorkspaceStatus(workspaceId?: string | null): Promise<void> {
  const id = (workspaceId ?? workspace.activeWorkspaceId ?? "").trim();
  if (!id) {
    workspace.status = null;
    workspace.statusError = null;
    return;
  }
  const current = ++statusSequence;
  workspace.statusError = null;
  try {
    const result = await workspaceStatus(id);
    if (current !== statusSequence) return;
    if (workspace.activeWorkspaceId === id || !workspace.activeWorkspaceId) {
      workspace.status = result;
    }
  } catch (error) {
    if (current !== statusSequence) return;
    workspace.statusError = normalizeError(error);
  }
}

export async function refreshWorkspaceData(workspaceId?: string | null): Promise<void> {
  await refreshWorkspaces();
  const id = workspaceId ?? workspace.activeWorkspaceId;
  if (id) {
    await Promise.all([refreshWorkspaceStatus(id), refreshCoreList()]);
  }
}

// --- workspace selection / boot ---------------------------------------------

async function restoreLegacyActiveTarget(operatedId: string): Promise<void> {
  if (
    connection.workspaceId === null &&
    connection.activeLibraryId &&
    connection.activeLibraryId !== operatedId
  ) {
    // Legacy HTTP MCP start resolves the supervisor's active runtime; restore
    // it when a non-active library was started from the console.
    await api.startCoreByLibrary(connection.activeLibraryId).catch(() => undefined);
  }
}

async function startContextCore(libraryId: string, alias?: string, name?: string | null): Promise<boolean> {
  try {
    const result = await api.startCoreByLibrary(libraryId);
    applyStartResult(result);
    if (alias) connection.activeLibraryAlias = alias;
    if (name) connection.activeLibraryName = name;
    return true;
  } catch (error) {
    markContextOffline(normalizeError(error), libraryId);
    return false;
  }
}

export interface EnterWorkspaceOptions {
  preferredLibrary?: string | null;
  record?: boolean;
  ensureCore?: boolean;
}

/**
 * Makes a workspace active, resolves its active member library and ensures
 * that library's Core is online (or marks the context offline for manual
 * start). Returns false only when the workspace cannot be loaded at all.
 */
export async function enterWorkspace(
  workspaceId: string,
  options: EnterWorkspaceOptions = {},
): Promise<boolean> {
  const id = workspaceId.trim();
  if (!id) return false;
  if (!workspace.loaded || !findWorkspace(id)) {
    await refreshWorkspaces();
  }
  let record = findWorkspace(id);
  if (!record) {
    try {
      const fetched = await getWorkspace(id);
      record = fetched.workspace;
      workspace.workspaces = [...workspace.workspaces.filter((item) => item.id !== id), record];
    } catch (error) {
      workspace.statusError = normalizeError(error);
      return false;
    }
  }
  workspace.activeWorkspaceId = id;
  await refreshWorkspaceStatus(id);
  const preferred =
    options.preferredLibrary ?? preferences.active_library_by_workspace[id] ?? null;
  const status = workspace.status && workspace.status.workspace_id === id ? workspace.status : null;
  const choice = resolveActiveWorkspaceLibrary(record, status, preferred);
  if (!choice) {
    workspace.statusError = {
      code: "invalid_request",
      message: "工作区没有可用素材库。",
      retryable: false,
      details: { reason: "empty_libraries", workspace_id: id },
    };
    return false;
  }
  workspace.activeLibraryId = choice.library_id;
  prepareContext({
    workspaceId: id,
    libraryId: choice.library_id,
    libraryAlias: choice.alias,
    libraryName: choice.name ?? null,
    libraryDir: choice.library_path ?? null,
  });
  if (options.record !== false) {
    void setLastWorkspace(id);
    void setActiveLibraryForWorkspace(id, choice.library_id);
  }
  let online = true;
  if (options.ensureCore !== false) {
    online = await startContextCore(choice.library_id, choice.alias, choice.name);
    void refreshWorkspaceStatus(id);
    void refreshCoreList();
  }
  return online || connection.workspaceId === id;
}

/** Selects another library inside the active workspace without stopping Cores. */
export async function selectWorkspaceLibrary(ref: string): Promise<boolean> {
  const workspaceId = workspace.activeWorkspaceId;
  if (!workspaceId) return false;
  const spec = ref.trim();
  if (!spec) return false;
  const record = findWorkspace(workspaceId);
  const choice = activeRecordChoice(record, workspaceId, spec);
  if (!choice) {
    throw normalizeError({
      code: "not_found",
      message: "素材库不属于当前工作区。",
      retryable: false,
      details: { reason: "library_not_found", library: spec, workspace_id: workspaceId },
    });
  }
  if (connection.activeLibraryId === choice.library_id && connection.server) {
    return true;
  }
  workspace.activeLibraryId = choice.library_id;
  prepareContext({
    workspaceId,
    libraryId: choice.library_id,
    libraryAlias: choice.alias,
    libraryName: choice.name ?? null,
    libraryDir: choice.library_path ?? null,
  });
  void setActiveLibraryForWorkspace(workspaceId, choice.library_id);
  const online = await startContextCore(choice.library_id, choice.alias, choice.name);
  void refreshWorkspaceStatus(workspaceId);
  void refreshCoreList();
  return online;
}

function activeRecordChoice(
  record: WorkspaceRecord | null,
  workspaceId: string,
  ref: string,
): WorkspaceLibraryChoice | null {
  const status = workspace.status && workspace.status.workspace_id === workspaceId ? workspace.status : null;
  const members = workspaceLibraryChoices(record, status);
  return members.find((member) => member.alias === ref || member.library_id === ref) ?? null;
}

/** Leaves workspace mode (used when opening a legacy single library). */
export function leaveWorkspace(): void {
  workspace.activeWorkspaceId = null;
  workspace.activeLibraryId = null;
  workspace.status = null;
  workspace.statusError = null;
  deactivateRuntimeStores();
  clearContext();
  void setLastWorkspace(null);
}

/** Opens a single library in legacy mode after clearing workspace selection. */
export async function openSingleLibrary(path: string): Promise<CoreStartResult> {
  leaveWorkspace();
  return openLibrary(path);
}

export async function createSingleLibrary(path: string): Promise<CoreStartResult> {
  const { createLibrary } = await import("./connection.ts");
  leaveWorkspace();
  return createLibrary(path);
}

/** Context boot: prefer `last_workspace`, otherwise fall back to legacy. */
export async function bootContext(): Promise<void> {
  await loadPreferences();
  const lastWorkspace = preferences.last_workspace?.trim() || "";
  if (lastWorkspace) {
    const loaded = await refreshWorkspaces();
    if (loaded && findWorkspace(lastWorkspace)) {
      const entered = await enterWorkspace(lastWorkspace, { record: false });
      if (entered) return;
      workspace.activeWorkspaceId = null;
      workspace.activeLibraryId = null;
      workspace.status = null;
      workspace.statusError = null;
    } else if (loaded) {
      void setLastWorkspace(null);
    }
  }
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
}

// --- workspace CRUD -----------------------------------------------------------

export async function createWorkspaceAction(input: WorkspaceCreateInput): Promise<WorkspaceRecord | null> {
  workspace.error = null;
  try {
    const result = await createWorkspace(input);
    await refreshWorkspaces();
    return result.workspace;
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
}

export async function updateWorkspaceAction(
  workspaceId: string,
  input: WorkspaceUpdateInput,
): Promise<WorkspaceRecord | null> {
  workspace.error = null;
  try {
    const result = await updateWorkspace(workspaceId, input);
    await refreshWorkspaces();
    if (workspace.activeWorkspaceId === workspaceId) await refreshWorkspaceStatus(workspaceId);
    return result.workspace;
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
}

export async function deleteWorkspaceAction(workspaceId: string): Promise<void> {
  const id = workspaceId.trim();
  const record = findWorkspace(id);
  const status = workspace.status && workspace.status.workspace_id === id ? workspace.status : null;
  const memberIds = new Set<string>();
  for (const member of record?.libraries ?? []) memberIds.add(member.library_id);
  for (const member of status?.libraries ?? []) memberIds.add(member.library_id);
  workspace.error = null;
  try {
    await deleteWorkspace(id);
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
  for (const libraryId of memberIds) clearLibraryCaches(libraryId);
  if (workspace.activeWorkspaceId === id) {
    workspace.activeWorkspaceId = null;
    workspace.activeLibraryId = null;
    workspace.status = null;
    workspace.statusError = null;
    clearContext();
  }
  void clearWorkspacePreferences(id);
  await refreshWorkspaces();
  void refreshCoreList();
}

// --- hub library management ---------------------------------------------------

export async function registerLibraryAction(
  input: HubLibraryRegisterInput,
): Promise<boolean> {
  workspace.error = null;
  try {
    await registerHubLibrary(input);
    await refreshWorkspaces();
    void refreshCoreList();
    if (workspace.activeWorkspaceId) void refreshWorkspaceStatus(workspace.activeWorkspaceId);
    return true;
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
}

export async function probeLibraryAction(alias?: string): Promise<HubLibraryProbeListResult> {
  try {
    const result = await probeHubLibrary(alias);
    await refreshWorkspaces();
    return result;
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
}

export async function removeLibraryAction(alias: string): Promise<void> {
  const name = alias.trim();
  const known = workspace.libraries.find((item) => item.alias === name);
  workspace.error = null;
  try {
    await removeHubLibrary(name);
  } catch (error) {
    workspace.error = normalizeError(error);
    throw workspace.error;
  }
  if (known) {
    clearLibraryCaches(known.library_id);
    if (connection.workspaceId === null && connection.activeLibraryId === known.library_id) {
      // The legacy single-library window was pointing at this registration;
      // leave its Core running but drop the stale UI binding.
      connection.activeLibraryId = null;
      connection.activeLibraryAlias = null;
      connection.activeLibraryName = null;
    }
  }
  await refreshWorkspaces();
  void refreshCoreList();
}

// --- per-library Core controls ------------------------------------------------

function isActiveWorkspaceLibrary(libraryId: string): boolean {
  return workspace.activeWorkspaceId !== null && connection.activeLibraryId === libraryId;
}

export async function startLibraryCoreAction(libraryId: string): Promise<void> {
  const id = libraryId.trim();
  workspace.coreError = null;
  try {
    const result = await api.startCoreByLibrary(id);
    if (isActiveWorkspaceLibrary(id)) {
      applyStartResult(result);
    } else {
      await restoreLegacyActiveTarget(id);
    }
    await Promise.all([
      refreshCoreList(),
      workspace.activeWorkspaceId ? refreshWorkspaceStatus(workspace.activeWorkspaceId) : Promise.resolve(),
    ]);
  } catch (error) {
    const apiError = normalizeError(error);
    workspace.coreError = apiError;
    if (isActiveWorkspaceLibrary(id)) markContextOffline(apiError, id);
    throw apiError;
  }
}

export async function stopLibraryCoreAction(libraryId: string): Promise<void> {
  const id = libraryId.trim();
  workspace.coreError = null;
  try {
    await stopCore(id);
    await Promise.all([
      refreshCoreList(),
      workspace.activeWorkspaceId ? refreshWorkspaceStatus(workspace.activeWorkspaceId) : Promise.resolve(),
    ]);
  } catch (error) {
    const apiError = normalizeError(error);
    workspace.coreError = apiError;
    throw apiError;
  }
}

export async function restartLibraryCoreAction(libraryId: string): Promise<void> {
  const id = libraryId.trim();
  workspace.coreError = null;
  try {
    const active = isActiveWorkspaceLibrary(id);
    const result = await api.restartCoreByLibrary(id);
    if (active) applyStartResult(result);
    else await restoreLegacyActiveTarget(id);
    await Promise.all([
      refreshCoreList(),
      workspace.activeWorkspaceId ? refreshWorkspaceStatus(workspace.activeWorkspaceId) : Promise.resolve(),
    ]);
  } catch (error) {
    const apiError = normalizeError(error);
    workspace.coreError = apiError;
    if (isActiveWorkspaceLibrary(id)) markContextOffline(apiError, id);
    throw apiError;
  }
}

/** Restarts the legacy single-library connection with explicit paths. */
export async function restartLegacyCore(libraryDir?: string, runtimeDir?: string): Promise<void> {
  const result = await restartCore(libraryDir, runtimeDir);
  applyStartResult(result);
}
