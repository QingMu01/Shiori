/**
 * Pure workspace / library context helpers (0.4.0).
 *
 * The workspace control layer only decides which registered library a UI
 * context points at; permissions, lifecycle filters and conflicts remain on
 * each library's Core. Keeping these decisions pure makes cache-key,
 * event-cursor, import-target and navigation rules testable without a Core.
 */

import { libraryNameFromPath } from "./library.ts";
import type {
  WorkspaceLibraryRef,
  WorkspaceLibraryStatus,
  WorkspaceRecord,
  WorkspaceStatus,
} from "./types/index.ts";

export const NO_LIBRARY_KEY = "default";

/** Namespace key for caches and per-library event loops. */
export function libraryContextKey(libraryId?: string | null): string {
  const trimmed = (libraryId ?? "").trim();
  return trimmed || NO_LIBRARY_KEY;
}

/** Key used by KeepAlive views so each workspace/library gets a fresh instance. */
export function viewContextKey(
  workspaceId?: string | null,
  libraryId?: string | null,
): string {
  const workspace = (workspaceId ?? "").trim();
  return `${workspace || "single"}:${libraryContextKey(libraryId)}`;
}

/** Key for caches that are additionally scoped to a resource id. */
export function libraryScopedKey(
  libraryId: string | null | undefined,
  ...parts: readonly string[]
): string {
  return [libraryContextKey(libraryId), ...parts].join(":");
}

export interface WorkspaceLibraryChoice {
  alias: string;
  library_id: string;
  name?: string | null;
  default: boolean;
  online?: boolean;
  library_path?: string;
  runtime_dir?: string;
  error_code?: string | null;
  error?: string | null;
}

function refMatches(ref: string, alias: string, libraryId: string): boolean {
  const spec = ref.trim();
  return spec !== "" && (spec === alias || spec === libraryId);
}

function fromRef(
  workspace: WorkspaceRecord,
  member: WorkspaceLibraryRef,
): WorkspaceLibraryChoice {
  return {
    alias: member.library_alias,
    library_id: member.library_id,
    default: member.library_alias === workspace.default_library,
  };
}

function fromStatus(member: WorkspaceLibraryStatus): WorkspaceLibraryChoice {
  return {
    alias: member.alias,
    library_id: member.library_id,
    name: member.name ?? null,
    default: member.default,
    online: member.core_online || member.online,
    library_path: member.library_path,
    runtime_dir: member.runtime_dir,
    error_code: member.error_code ?? null,
    error: member.error ?? null,
  };
}

/** Members in workspace order, preferring live status diagnostics when present. */
export function workspaceLibraryChoices(
  workspace: WorkspaceRecord | null | undefined,
  status?: WorkspaceStatus | null,
): WorkspaceLibraryChoice[] {
  if (!workspace) return [];
  if (status && status.workspace_id === workspace.id && status.libraries.length > 0) {
    return status.libraries.map(fromStatus);
  }
  return workspace.libraries.map((member) => fromRef(workspace, member));
}

/**
 * Chooses the active library for a workspace: the stored preference when it is
 * still a member, then the workspace default, then the first member.
 */
export function resolveActiveWorkspaceLibrary(
  workspace: WorkspaceRecord | null | undefined,
  status: WorkspaceStatus | null | undefined,
  preferredRef?: string | null,
): WorkspaceLibraryChoice | null {
  const choices = workspaceLibraryChoices(workspace, status);
  if (choices.length === 0) return null;
  const preferred = (preferredRef ?? "").trim();
  if (preferred) {
    const matched = choices.find((choice) =>
      refMatches(preferred, choice.alias, choice.library_id),
    );
    if (matched) return matched;
  }
  const defaultRef = (status?.default_library ?? workspace?.default_library ?? "").trim();
  if (defaultRef) {
    const matched = choices.find((choice) =>
      refMatches(defaultRef, choice.alias, choice.library_id),
    );
    if (matched) return matched;
  }
  return choices.find((choice) => choice.default) ?? choices[0] ?? null;
}

export function findWorkspaceLibrary(
  status: WorkspaceStatus | null | undefined,
  ref: string,
): WorkspaceLibraryStatus | null {
  if (!status) return null;
  const spec = ref.trim();
  if (!spec) return null;
  return (
    status.libraries.find(
      (library) => library.alias === spec || library.library_id === spec,
    ) ?? null
  );
}

/** Routes a workspace search hit to its owning library inside the active workspace. */
export function resolveWorkspaceSearchTarget(
  status: WorkspaceStatus | null | undefined,
  libraryId: string,
): WorkspaceLibraryChoice | null {
  const member = findWorkspaceLibrary(status, libraryId);
  return member ? fromStatus(member) : null;
}

export function workspaceLibraryLabel(
  choice: Pick<WorkspaceLibraryChoice, "alias" | "name"> | null | undefined,
): string {
  if (!choice) return "未选择素材库";
  const name = choice.name?.trim();
  return name ? `${name}（${choice.alias}）` : choice.alias;
}

export function activeLibraryPathCandidate(input: {
  libraryPath?: string | null;
  workspaceLibraryPath?: string | null;
  aliasOrId?: string | null;
}): string {
  const direct = (input.libraryPath ?? "").trim();
  if (direct) return direct;
  const fromWorkspace = (input.workspaceLibraryPath ?? "").trim();
  if (fromWorkspace) return fromWorkspace;
  return (input.aliasOrId ?? "").trim();
}

export function activeLibraryDisplayName(input: {
  workspaceLibraryName?: string | null;
  alias?: string | null;
  libraryPath?: string | null;
}): string {
  const name = input.workspaceLibraryName?.trim();
  if (name) return name;
  const alias = input.alias?.trim();
  if (alias) return alias;
  return libraryNameFromPath(input.libraryPath);
}

// --- import / approval targeting -------------------------------------------

export interface ImportTargetInput {
  /** Library captured when the current upload started; switching is locked while set. */
  wizardLibraryId?: string | null;
  /** Currently active library context in the window. */
  activeLibraryId?: string | null;
  /** Legacy single-library connected library id. */
  connectedLibraryId?: string | null;
}

export interface TargetResolution {
  libraryId: string | null;
  error: "missing_target_library" | null;
}

/**
 * Resolves the library an import upload/plan/commit must target. A wizard that
 * already started an upload stays pinned to its captured library; fresh
 * uploads use the active library or the legacy connected library.
 */
export function resolveImportTargetLibrary(input: ImportTargetInput): TargetResolution {
  const wizard = (input.wizardLibraryId ?? "").trim();
  if (wizard) return { libraryId: wizard, error: null };
  const active = (input.activeLibraryId ?? "").trim();
  if (active) return { libraryId: active, error: null };
  const connected = (input.connectedLibraryId ?? "").trim();
  if (connected) return { libraryId: connected, error: null };
  return { libraryId: null, error: "missing_target_library" };
}

/** Upload progress events without `library_id` are legacy single-Core events. */
export function uploadProgressMatchesLibrary(
  progressLibraryId: string | null | undefined,
  targetLibraryId: string | null | undefined,
): boolean {
  const eventKey = (progressLibraryId ?? "").trim();
  if (!eventKey) return true;
  const targetKey = (targetLibraryId ?? "").trim();
  if (!targetKey) return false;
  return eventKey === targetKey;
}

export interface ApprovalTargetInput {
  activeLibraryId?: string | null;
  connectedLibraryId?: string | null;
  /** Optional library id captured with a detail request; must agree when present. */
  detailLibraryId?: string | null;
}

/**
 * Approvals are always routed to the active library; the backend rejects
 * cross-library approval ids. A mismatched captured detail scope is treated as
 * stale rather than silently retargeted.
 */
export function resolveApprovalTargetLibrary(input: ApprovalTargetInput): {
  libraryId: string | null;
  stale: boolean;
} {
  const active = (input.activeLibraryId ?? input.connectedLibraryId ?? "").trim() || null;
  const detail = (input.detailLibraryId ?? "").trim();
  if (detail && active && detail !== active) {
    return { libraryId: active, stale: true };
  }
  return { libraryId: active, stale: false };
}

/** True when a captured library still matches the current active context. */
export function libraryHandoffMatches(
  handoffLibraryId: string | null | undefined,
  activeLibraryId: string | null | undefined,
): boolean {
  const handoff = (handoffLibraryId ?? "").trim();
  if (!handoff) return true;
  return handoff === (activeLibraryId ?? "").trim();
}


/** Joins a child folder onto a user-picked parent using the platform separator. */
export function joinChildPath(parent: string, child: string, platform?: string): string {
  const base = parent.trim();
  const leaf = child.trim();
  if (!base) return leaf;
  if (!leaf) return base;
  let separator = "/";
  if (base.includes("\\") && !base.includes("/")) separator = "\\";
  else if (base.includes("/")) separator = "/";
  else if (/^[A-Za-z]:/.test(base) || (platform ?? "").toLowerCase().includes("win")) {
    separator = "\\";
  }
  const hasTrailing = /[\\/]$/.test(base);
  return `${base}${hasTrailing ? "" : separator}${leaf}`;
}
