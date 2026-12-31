/**
 * Reactive local preferences. In-memory updates are applied synchronously and
 * persisted through a serial queue so rapid changes (for example opening a
 * library then recording its runtime dir) cannot land out of order.
 */

import { reactive } from "vue";

import {
  loadPreferences as desktopLoadPreferences,
  savePreferences as desktopSavePreferences,
} from "../core/shell/desktop.ts";
import {
  applyPreferencesPatch,
  clearWorkspacePreferencesIn,
  clonePreferences,
  emptyPreferences,
  normalizePreferences,
  recordRecentLibraryIn,
  removeAgentProfileIn,
  removeRecentLibraryIn,
  setActiveLibraryForWorkspaceIn,
  setHintIn,
  setLastWorkspaceIn,
  upsertAgentProfileIn,
} from "../core/shell/preferences.ts";
import { normalizeError } from "../core/transport.ts";
import type { AgentProfile, ApiError, Preferences, PreferencesPatch } from "../core/types/index.ts";

export const preferences = reactive<Preferences>(emptyPreferences());

export interface PreferencesStatus {
  loading: boolean;
  loaded: boolean;
  saving: boolean;
  error: ApiError | null;
}

export const preferencesStatus = reactive<PreferencesStatus>({
  loading: false,
  loaded: false,
  saving: false,
  error: null,
});

let revision = 0;
let loadPromise: Promise<void> | null = null;
let saveChain: Promise<void> = Promise.resolve();
let pendingSaves = 0;

function applyState(next: Preferences): void {
  const normalized = normalizePreferences(next);
  preferences.version = normalized.version;
  preferences.last_library = normalized.last_library;
  preferences.last_runtime_dir = normalized.last_runtime_dir;
  preferences.last_workspace = normalized.last_workspace;
  preferences.active_library_by_workspace = { ...normalized.active_library_by_workspace };
  preferences.recent_libraries = normalized.recent_libraries;
  preferences.agents = normalized.agents;
  preferences.hints = normalized.hints;
  preferences.mcp_bin_override = normalized.mcp_bin_override ?? null;
}

function enqueueSave(): Promise<void> {
  const snapshot = clonePreferences(preferences);
  pendingSaves += 1;
  preferencesStatus.saving = true;
  const run = saveChain.then(async () => {
    try {
      const saved = await desktopSavePreferences(snapshot);
      preferencesStatus.error = null;
      if (pendingSaves === 1) {
        // No newer local mutation is queued; adopt the store's normalized copy.
        applyState(saved);
      }
    } catch (caught) {
      preferencesStatus.error = normalizeError(caught);
    } finally {
      pendingSaves = Math.max(0, pendingSaves - 1);
      if (pendingSaves === 0) preferencesStatus.saving = false;
    }
  });
  saveChain = run;
  return run;
}

function mutate(updater: (current: Preferences) => Preferences): Promise<void> {
  const next = updater(normalizePreferences(preferences));
  applyState(next);
  revision += 1;
  return enqueueSave();
}

/** Loads preferences once; failure keeps defaults and records the error. */
export function loadPreferences(): Promise<void> {
  if (preferencesStatus.loaded) return Promise.resolve();
  if (loadPromise) return loadPromise;
  const startRevision = revision;
  preferencesStatus.loading = true;
  preferencesStatus.error = null;
  loadPromise = (async () => {
    try {
      const loaded = await desktopLoadPreferences();
      if (revision === startRevision) applyState(loaded);
    } catch (caught) {
      preferencesStatus.error = normalizeError(caught);
    } finally {
      preferencesStatus.loading = false;
      preferencesStatus.loaded = true;
      loadPromise = null;
    }
  })();
  return loadPromise;
}

/** Applies an optional patch and persists the latest preferences snapshot. */
export function savePreferences(patch?: PreferencesPatch): Promise<void> {
  if (!patch) return enqueueSave();
  const next = applyPreferencesPatch(normalizePreferences(preferences), patch);
  applyState(next);
  revision += 1;
  return enqueueSave();
}

export function recordRecentLibrary(
  path: string,
  name?: string,
  runtimeDir?: string,
): Promise<void> {
  return mutate((current) => recordRecentLibraryIn(current, path, name, runtimeDir));
}

export function removeRecentLibrary(path: string): Promise<void> {
  return mutate((current) => removeRecentLibraryIn(current, path));
}

export function upsertAgentProfile(profile: AgentProfile): Promise<void> {
  return mutate((current) => upsertAgentProfileIn(current, profile));
}

export function removeAgentProfile(principalOrId: string): Promise<void> {
  return mutate((current) => removeAgentProfileIn(current, principalOrId));
}

export function setHint(key: string, value = true): Promise<void> {
  return mutate((current) => setHintIn(current, key, value));
}

export function setLastWorkspace(workspaceId: string | null): Promise<void> {
  return mutate((current) => setLastWorkspaceIn(current, workspaceId));
}

export function setActiveLibraryForWorkspace(
  workspaceId: string,
  libraryRef: string | null,
): Promise<void> {
  return mutate((current) => setActiveLibraryForWorkspaceIn(current, workspaceId, libraryRef));
}

export function clearWorkspacePreferences(workspaceId: string): Promise<void> {
  return mutate((current) => clearWorkspacePreferencesIn(current, workspaceId));
}
