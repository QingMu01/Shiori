/**
 * Pure grouping of Core sessions into UI "agents": a saved profile owns one
 * principal id, and every session opened for that principal is folded into the
 * same card. Core still owns sessions, tiers and revocation.
 */

import { suggestPrincipalId } from "./mcpConfig.ts";
import type {
  AgentProfile,
  CapabilityTier,
  McpTransport,
  PrincipalKind,
  PrincipalRef,
  SessionInfo,
} from "./types.ts";

export type AgentGroupStatus = "waiting" | "connected" | "inactive" | "unnamed";

export interface AgentSessionGroup {
  /** Profile principal id, or the unmatched principal id. */
  key: string;
  principal_id: string;
  principal_kind: PrincipalKind;
  display_name: string;
  matched: boolean;
  profile?: AgentProfile;
  sessions: SessionInfo[];
  active_sessions: SessionInfo[];
  active_count: number;
  expired_count: number;
  revoked_count: number;
  newest_active: SessionInfo | null;
  latest_session: SessionInfo | null;
  effective_tier: CapabilityTier | null;
  client_name?: string;
  adapter?: string;
  output_root_ids: string[];
  last_used_at?: string;
  status: AgentGroupStatus;
}

const TIER_RANK: Record<CapabilityTier, number> = {
  read_only: 0,
  metadata_write: 1,
  full_content_write: 2,
};

function tierRank(tier: CapabilityTier): number {
  return TIER_RANK[tier] ?? -1;
}

function timestamp(value: string | undefined): number {
  if (!value) return 0;
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? 0 : parsed;
}

function sessionRecency(session: SessionInfo): number {
  return timestamp(session.last_used_at) || timestamp(session.created_at);
}

function sortNewestFirst(sessions: readonly SessionInfo[]): SessionInfo[] {
  return [...sessions].sort((left, right) => {
    const diff = sessionRecency(right) - sessionRecency(left);
    if (diff !== 0) return diff;
    return left.session_id.localeCompare(right.session_id);
  });
}

function highestActiveTier(sessions: readonly SessionInfo[]): CapabilityTier | null {
  let highest: CapabilityTier | null = null;
  for (const session of sessions) {
    if (session.status !== "active") continue;
    if (highest === null || tierRank(session.tier) > tierRank(highest)) highest = session.tier;
  }
  return highest;
}

function groupDisplayName(profile: AgentProfile | undefined, sessions: SessionInfo[], principalId: string): string {
  const profileName = profile?.name?.trim();
  if (profileName) return profileName;
  const principalDisplay = sessions.find((session) => session.principal.display_name?.trim())?.principal.display_name?.trim();
  if (principalDisplay) return principalDisplay;
  return principalId.trim() || "未命名连接";
}

function buildGroup(
  principalId: string,
  principalKind: PrincipalKind,
  profile: AgentProfile | undefined,
  inputSessions: readonly SessionInfo[],
): AgentSessionGroup {
  const sessions = sortNewestFirst(inputSessions);
  const activeSessions = sessions.filter((session) => session.status === "active");
  const expiredCount = sessions.filter((session) => session.status === "expired").length;
  const revokedCount = sessions.filter((session) => session.status === "revoked").length;
  const newestActive = activeSessions[0] ?? null;
  const latestSession = sessions[0] ?? null;
  const outputRoots = new Set<string>();
  for (const session of activeSessions) {
    for (const rootId of session.scope.output_root_ids ?? []) {
      if (rootId.trim()) outputRoots.add(rootId);
    }
  }
  const status: AgentGroupStatus = !profile
    ? "unnamed"
    : activeSessions.length > 0
      ? "connected"
      : sessions.length > 0
        ? "inactive"
        : "waiting";
  const group: AgentSessionGroup = {
    key: principalId,
    principal_id: principalId,
    principal_kind: principalKind,
    display_name: groupDisplayName(profile, sessions, principalId),
    matched: Boolean(profile),
    sessions,
    active_sessions: activeSessions,
    active_count: activeSessions.length,
    expired_count: expiredCount,
    revoked_count: revokedCount,
    newest_active: newestActive,
    latest_session: latestSession,
    effective_tier: highestActiveTier(activeSessions),
    output_root_ids: [...outputRoots].sort(),
    status,
  };
  if (profile) group.profile = profile;
  const clientName = newestActive?.client_name ?? latestSession?.client_name;
  if (clientName) group.client_name = clientName;
  const adapter = newestActive?.adapter ?? latestSession?.adapter;
  if (adapter) group.adapter = adapter;
  const lastUsed = newestActive?.last_used_at ?? latestSession?.last_used_at;
  if (lastUsed) group.last_used_at = lastUsed;
  return group;
}

/**
 * Groups sessions by profile principal_id; unmatched principals become
 * `unnamed` groups. Saved profiles without any session still appear as
 * `waiting` cards so users see agents that have not connected yet.
 */
export function groupAgentSessions(
  sessions: readonly SessionInfo[],
  profiles: readonly AgentProfile[] = [],
): AgentSessionGroup[] {
  const sessionsByPrincipal = new Map<string, SessionInfo[]>();
  for (const session of sessions) {
    const principalId = session.principal.id.trim();
    const bucket = sessionsByPrincipal.get(principalId);
    if (bucket) bucket.push(session);
    else sessionsByPrincipal.set(principalId, [session]);
  }

  const profileByPrincipal = new Map<string, AgentProfile>();
  for (const profile of profiles) {
    const principalId = profile.principal_id.trim();
    if (!principalId || profileByPrincipal.has(principalId)) continue;
    profileByPrincipal.set(principalId, profile);
  }

  const groups: AgentSessionGroup[] = [];
  const matched = new Set<string>();
  for (const [principalId, profile] of profileByPrincipal) {
    matched.add(principalId);
    const principalSessions = sessionsByPrincipal.get(principalId) ?? [];
    const principalKind = principalSessions[0]?.principal.kind ?? "ai";
    groups.push(buildGroup(principalId, principalKind, profile, principalSessions));
  }
  const unmatched = [...sessionsByPrincipal.entries()]
    .filter(([principalId]) => !matched.has(principalId))
    .sort(([left], [right]) => left.localeCompare(right));
  for (const [principalId, principalSessions] of unmatched) {
    groups.push(
      buildGroup(principalId, principalSessions[0]?.principal.kind ?? "ai", undefined, principalSessions),
    );
  }
  return groups;
}

export function activeSessionsFor(group: AgentSessionGroup): SessionInfo[];
export function activeSessionsFor(sessions: readonly SessionInfo[]): SessionInfo[];
export function activeSessionsFor(value: AgentSessionGroup | readonly SessionInfo[]): SessionInfo[] {
  const sessions = Array.isArray(value) ? value : (value as AgentSessionGroup).sessions;
  return sortNewestFirst(sessions.filter((session) => session.status === "active"));
}

export function groupTier(group: AgentSessionGroup | readonly SessionInfo[]): CapabilityTier | null {
  const sessions = Array.isArray(group) ? group : (group as AgentSessionGroup).sessions;
  return highestActiveTier(sessions);
}

export function sessionsForProfile(
  sessions: readonly SessionInfo[],
  profile: AgentProfile | string,
): SessionInfo[] {
  const principalId = (typeof profile === "string" ? profile : profile.principal_id).trim();
  if (!principalId) return [];
  return sortNewestFirst(sessions.filter((session) => session.principal.id.trim() === principalId));
}

export interface CreateProfileOptions {
  name?: string;
  clientPreset?: string;
  transport?: McpTransport;
  now?: string;
}

export function createProfileForPrincipal(
  principal: PrincipalRef,
  existingProfiles: readonly AgentProfile[] = [],
  options: CreateProfileOptions = {},
): AgentProfile {
  const principalId = principal.id.trim();
  const name =
    options.name?.trim() ||
    principal.display_name?.trim() ||
    principalId ||
    "未命名连接";
  const id = suggestPrincipalId(
    name === "未命名连接" ? principalId || "agent" : name,
    existingProfiles.map((profile) => profile.id),
  );
  return {
    id,
    name,
    principal_id: principalId || id,
    client_preset: options.clientPreset?.trim() || "generic",
    created_at: options.now?.trim() || new Date().toISOString(),
    ...(options.transport === "http" ? { transport: "http" as const } : {}),
  };
}

/** Draft profiles for unmatched session principals, in first-seen order. */
export function agentProfilesFromSessions(
  sessions: readonly SessionInfo[],
  existingProfiles: readonly AgentProfile[] = [],
  now?: string,
): AgentProfile[] {
  const known = new Set(existingProfiles.map((profile) => profile.principal_id.trim()).filter(Boolean));
  const created: AgentProfile[] = [];
  for (const session of sessions) {
    const principalId = session.principal.id.trim();
    if (!principalId || known.has(principalId)) continue;
    known.add(principalId);
    const profile = createProfileForPrincipal(session.principal, [...existingProfiles, ...created], {
      now,
    });
    created.push(profile);
  }
  return created;
}
