/**
 * Pure normalization and immutable mutations for local desktop preferences.
 * The Rust store is authoritative on disk; these helpers keep the in-memory
 * view state predictable and make the rules testable under node:test.
 *
 * Preferences version 2 adds workspace state (`last_workspace`,
 * `active_library_by_workspace`) and optional agent `workspace_id`. Version 1
 * documents are migrated by filling defaults; new v2 fields are always kept.
 */

import { libraryNameFromPath } from "../library.ts";
import type {
  AgentProfile,
  Preferences,
  PreferencesPatch,
  RecentLibrary,
} from "../types/index.ts";

export const MAX_RECENT_LIBRARIES = 8;
export const PREFERENCES_VERSION = 2;
export const PREFERENCES_STORAGE_KEY = "shiori.desktop.preferences.v1";

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function text(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

function timestampValue(value: string): number {
  if (!value) return 0;
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? 0 : parsed;
}

function normalizeRecentEntry(value: unknown): RecentLibrary | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const path = text(raw.path);
  if (!path) return null;
  const name = text(raw.name) ?? libraryNameFromPath(path);
  const runtimeDir = text(raw.runtime_dir) ?? text(raw.runtimeDir) ?? undefined;
  const lastOpenedAt = text(raw.last_opened_at) ?? text(raw.lastOpenedAt) ?? "";
  const entry: RecentLibrary = { path, name, last_opened_at: lastOpenedAt };
  if (runtimeDir) entry.runtime_dir = runtimeDir;
  return entry;
}

export function normalizeRecentLibraries(value: unknown): RecentLibrary[] {
  if (!Array.isArray(value)) return [];
  const entries: RecentLibrary[] = [];
  for (const item of value) {
    const entry = normalizeRecentEntry(item);
    if (entry) entries.push(entry);
  }
  entries.sort((left, right) => timestampValue(right.last_opened_at) - timestampValue(left.last_opened_at));
  const deduped: RecentLibrary[] = [];
  const seen = new Set<string>();
  for (const entry of entries) {
    if (seen.has(entry.path)) continue;
    seen.add(entry.path);
    deduped.push(entry);
    if (deduped.length >= MAX_RECENT_LIBRARIES) break;
  }
  return deduped;
}

export function normalizeAgentProfile(value: unknown): AgentProfile | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const principalId = text(raw.principal_id) ?? text(raw.principalId);
  const id = text(raw.id) ?? principalId;
  if (!id || !principalId) return null;
  const name = text(raw.name) ?? principalId;
  const clientPreset = text(raw.client_preset) ?? text(raw.clientPreset) ?? "generic";
  const createdAt = text(raw.created_at) ?? text(raw.createdAt) ?? "";
  const transport = raw.transport === "http" ? "http" : undefined;
  const workspaceId = text(raw.workspace_id) ?? text(raw.workspaceId) ?? undefined;
  return {
    id,
    name,
    principal_id: principalId,
    client_preset: clientPreset,
    created_at: createdAt,
    ...(transport ? { transport } : {}),
    ...(workspaceId ? { workspace_id: workspaceId } : {}),
  };
}

export function normalizeAgentProfiles(value: unknown): AgentProfile[] {
  if (!Array.isArray(value)) return [];
  const profiles: AgentProfile[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    const profile = normalizeAgentProfile(item);
    if (!profile || seen.has(profile.id)) continue;
    seen.add(profile.id);
    profiles.push(profile);
  }
  return profiles;
}

function normalizeHints(value: unknown): Record<string, boolean> {
  const raw = asRecord(value);
  if (!raw) return {};
  const hints: Record<string, boolean> = {};
  for (const [key, entry] of Object.entries(raw)) {
    const name = key.trim();
    if (name && typeof entry === "boolean") hints[name] = entry;
  }
  return hints;
}

function normalizeActiveLibraries(value: unknown): Record<string, string> {
  const raw = asRecord(value);
  if (!raw) return {};
  const map: Record<string, string> = {};
  for (const [key, entry] of Object.entries(raw)) {
    const workspaceId = key.trim();
    const library = text(entry);
    if (workspaceId && library) map[workspaceId] = library;
  }
  return map;
}

export function emptyPreferences(): Preferences {
  return {
    version: PREFERENCES_VERSION,
    last_library: null,
    last_runtime_dir: null,
    last_workspace: null,
    active_library_by_workspace: {},
    recent_libraries: [],
    agents: [],
    hints: {},
    mcp_bin_override: null,
  };
}

/** Defensive normalization for preferences read from Tauri or localStorage. */
export function normalizePreferences(value: unknown): Preferences {
  const raw = asRecord(value);
  if (!raw) return emptyPreferences();
  return {
    version: PREFERENCES_VERSION,
    last_library: text(raw.last_library) ?? text(raw.lastLibrary),
    last_runtime_dir: text(raw.last_runtime_dir) ?? text(raw.lastRuntimeDir),
    last_workspace: text(raw.last_workspace) ?? text(raw.lastWorkspace),
    active_library_by_workspace: normalizeActiveLibraries(
      raw.active_library_by_workspace ?? raw.activeLibraryByWorkspace,
    ),
    recent_libraries: normalizeRecentLibraries(raw.recent_libraries ?? raw.recentLibraries),
    agents: normalizeAgentProfiles(raw.agents),
    hints: normalizeHints(raw.hints),
    mcp_bin_override: text(raw.mcp_bin_override) ?? text(raw.mcpBinOverride),
  };
}

export function clonePreferences(preferences: Preferences): Preferences {
  return normalizePreferences(preferences);
}

/** Applies a partial update while ignoring absent (undefined) keys. */
export function applyPreferencesPatch(preferences: Preferences, patch?: PreferencesPatch): Preferences {
  if (!patch) return normalizePreferences(preferences);
  const candidate: Record<string, unknown> = { ...preferences };
  for (const [key, value] of Object.entries(patch)) {
    if (value !== undefined) candidate[key] = value;
  }
  return normalizePreferences(candidate);
}

export function recordRecentLibraryIn(
  preferences: Preferences,
  path: string,
  name?: string,
  runtimeDir?: string,
  now: string = new Date().toISOString(),
): Preferences {
  const trimmedPath = path.trim();
  if (!trimmedPath) return preferences;
  const current = normalizePreferences(preferences);
  const existing = current.recent_libraries.find((entry) => entry.path === trimmedPath);
  const resolvedName = name?.trim() || existing?.name || libraryNameFromPath(trimmedPath);
  const resolvedRuntime = runtimeDir?.trim() || existing?.runtime_dir;
  const entry: RecentLibrary = {
    path: trimmedPath,
    name: resolvedName,
    last_opened_at: now.trim() || new Date().toISOString(),
  };
  if (resolvedRuntime) entry.runtime_dir = resolvedRuntime;
  const recent = normalizeRecentLibraries([entry, ...current.recent_libraries.filter((item) => item.path !== trimmedPath)]);
  return {
    ...current,
    last_library: trimmedPath,
    last_runtime_dir: resolvedRuntime ?? current.last_runtime_dir,
    recent_libraries: recent,
  };
}

export function removeRecentLibraryIn(preferences: Preferences, path: string): Preferences {
  const trimmedPath = path.trim();
  if (!trimmedPath) return preferences;
  const current = normalizePreferences(preferences);
  const recent = current.recent_libraries.filter((entry) => entry.path !== trimmedPath);
  if (recent.length === current.recent_libraries.length) return current;
  return {
    ...current,
    last_library: current.last_library === trimmedPath ? null : current.last_library,
    recent_libraries: recent,
  };
}

export function setLastWorkspaceIn(preferences: Preferences, workspaceId: string | null): Preferences {
  const current = normalizePreferences(preferences);
  const trimmed = workspaceId?.trim() || null;
  if (current.last_workspace === trimmed) return current;
  return { ...current, last_workspace: trimmed };
}

/** Records the preferred library (alias or library id) for one workspace. */
export function setActiveLibraryForWorkspaceIn(
  preferences: Preferences,
  workspaceId: string,
  libraryRef: string | null,
): Preferences {
  const current = normalizePreferences(preferences);
  const id = workspaceId.trim();
  if (!id) return current;
  const nextMap = { ...current.active_library_by_workspace };
  const trimmedRef = libraryRef?.trim() || "";
  if (trimmedRef) nextMap[id] = trimmedRef;
  else delete nextMap[id];
  return { ...current, active_library_by_workspace: nextMap };
}

export function clearWorkspacePreferencesIn(preferences: Preferences, workspaceId: string): Preferences {
  const current = normalizePreferences(preferences);
  const id = workspaceId.trim();
  if (!id) return current;
  const nextMap = { ...current.active_library_by_workspace };
  delete nextMap[id];
  return {
    ...current,
    last_workspace: current.last_workspace === id ? null : current.last_workspace,
    active_library_by_workspace: nextMap,
  };
}

export function upsertAgentProfileIn(preferences: Preferences, profile: AgentProfile): Preferences {
  const normalized = normalizeAgentProfile(profile);
  if (!normalized) return preferences;
  const current = normalizePreferences(preferences);
  const agents = [...current.agents];
  const index = agents.findIndex(
    (item) => item.id === normalized.id || item.principal_id === normalized.principal_id,
  );
  const next: AgentProfile = {
    ...normalized,
    created_at: normalized.created_at || (index >= 0 ? agents[index].created_at : new Date().toISOString()),
  };
  if (index >= 0) agents[index] = next;
  else agents.push(next);
  return { ...current, agents };
}

export function removeAgentProfileIn(preferences: Preferences, principalOrId: string): Preferences {
  const key = principalOrId.trim();
  if (!key) return preferences;
  const current = normalizePreferences(preferences);
  const agents = current.agents.filter((item) => item.id !== key && item.principal_id !== key);
  if (agents.length === current.agents.length) return current;
  return { ...current, agents };
}

export function setHintIn(preferences: Preferences, key: string, value: boolean): Preferences {
  const normalizedKey = key.trim();
  if (!normalizedKey) return preferences;
  const current = normalizePreferences(preferences);
  return { ...current, hints: { ...current.hints, [normalizedKey]: value } };
}
