import assert from "node:assert/strict";
import { test } from "node:test";

import {
  activeSessionsFor,
  agentProfilesFromSessions,
  createProfileForPrincipal,
  groupAgentSessions,
  groupTier,
  sessionsForProfile,
} from "./agents.ts";
import type { AgentProfile, SessionInfo } from "./types.ts";

function session(overrides: Partial<SessionInfo> & { id?: string } = {}): SessionInfo {
  const id = overrides.session_id ?? overrides.id ?? "s1";
  const { id: _ignored, ...rest } = overrides;
  return {
    session_id: id,
    principal: { kind: "ai", id: "agent-a", display_name: "助手" },
    adapter: "mcp",
    client_name: "DSH",
    tier: "read_only",
    scope: { library_id: "lib-1" },
    status: "active",
    created_at: "2026-12-20T10:00:00Z",
    expires_at: "2027-12-20T10:00:00Z",
    quota: {},
    ...rest,
  };
}

const dshProfile: AgentProfile = {
  id: "profile-1",
  name: "我的 DSH",
  principal_id: "agent-a",
  client_preset: "dsh",
  created_at: "2026-12-01T00:00:00Z",
};

test("sessions with the same principal fold into one profile group", () => {
  const sessions: SessionInfo[] = [
    session({
      session_id: "old",
      status: "revoked",
      tier: "full_content_write",
      last_used_at: "2026-12-19T10:00:00Z",
    }),
    session({
      session_id: "active-new",
      tier: "metadata_write",
      created_at: "2026-12-20T10:00:00Z",
      last_used_at: "2026-12-21T09:00:00Z",
      scope: { library_id: "lib-1", output_root_ids: ["root-b", "root-a"] },
    }),
    session({
      session_id: "active-old",
      tier: "full_content_write",
      created_at: "2026-12-20T08:00:00Z",
      scope: { library_id: "lib-1", output_root_ids: ["root-c"] },
    }),
    session({
      session_id: "expired",
      status: "expired",
      created_at: "2026-12-18T08:00:00Z",
    }),
  ];
  const groups = groupAgentSessions(sessions, [dshProfile]);
  assert.equal(groups.length, 1);
  const group = groups[0];
  assert.equal(group.key, "agent-a");
  assert.equal(group.matched, true);
  assert.equal(group.display_name, "我的 DSH");
  assert.equal(group.status, "connected");
  assert.equal(group.active_count, 2);
  assert.equal(group.expired_count, 1);
  assert.equal(group.revoked_count, 1);
  assert.equal(group.sessions.length, 4);
  assert.equal(group.newest_active?.session_id, "active-new");
  assert.equal(group.effective_tier, "full_content_write");
  assert.equal(groupTier(group), "full_content_write");
  assert.deepEqual(
    activeSessionsFor(group).map((item) => item.session_id),
    ["active-new", "active-old"],
  );
  assert.deepEqual(group.output_root_ids, ["root-a", "root-b", "root-c"]);
  assert.equal(group.client_name, "DSH");
  assert.equal(group.adapter, "mcp");
  assert.equal(group.last_used_at, "2026-12-21T09:00:00Z");
});

test("saved profiles without sessions wait for first connection", () => {
  const groups = groupAgentSessions([], [dshProfile]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].status, "waiting");
  assert.equal(groups[0].active_count, 0);
  assert.equal(groups[0].effective_tier, null);
  assert.equal(groups[0].newest_active, null);
  assert.equal(groups[0].display_name, "我的 DSH");
  assert.equal(groupTier(groups[0]), null);
});

test("revoked-only profiles are inactive with no effective tier", () => {
  const sessions = [
    session({ session_id: "r1", status: "revoked", tier: "full_content_write" }),
    session({ session_id: "r2", status: "expired", tier: "metadata_write", created_at: "2026-12-21T10:00:00Z" }),
  ];
  const [group] = groupAgentSessions(sessions, [dshProfile]);
  assert.equal(group.status, "inactive");
  assert.equal(group.active_count, 0);
  assert.equal(group.revoked_count, 1);
  assert.equal(group.expired_count, 1);
  assert.equal(group.effective_tier, null);
  assert.equal(group.newest_active, null);
  assert.equal(group.latest_session?.session_id, "r2");
  assert.deepEqual(activeSessionsFor(group), []);
});

test("unmatched principals become unnamed groups without a profile", () => {
  const sessions = [
    session({
      session_id: "u1",
      principal: { kind: "ai", id: "agent-z", display_name: "陌生连接" },
    }),
    session({
      session_id: "u2",
      principal: { kind: "ai", id: "agent-b" },
      client_name: undefined,
    }),
    session({
      session_id: "u1b",
      principal: { kind: "ai", id: "agent-z", display_name: "陌生连接" },
      created_at: "2026-12-19T00:00:00Z",
    }),
  ];
  const groups = groupAgentSessions(sessions, []);
  assert.deepEqual(groups.map((group) => group.key), ["agent-b", "agent-z"]);
  const b = groups[0];
  assert.equal(b.matched, false);
  assert.equal(b.status, "unnamed");
  assert.equal(b.display_name, "agent-b");
  assert.equal(b.active_count, 1);
  const z = groups[1];
  assert.equal(z.display_name, "陌生连接");
  assert.equal(z.sessions.length, 2);
  assert.equal(z.newest_active?.session_id, "u1");
});

test("display name falls back to the unnamed placeholder when nothing identifies a principal", () => {
  const sessions = [session({ principal: { kind: "ai", id: "" } })];
  const [group] = groupAgentSessions(sessions, []);
  assert.equal(group.display_name, "未命名连接");
  assert.equal(group.status, "unnamed");
});

test("profile session filters accept a profile object or principal id", () => {
  const sessions = [
    session({ session_id: "a1", principal: { kind: "ai", id: "agent-a" } }),
    session({ session_id: "b1", principal: { kind: "ai", id: "agent-b" } }),
  ];
  assert.deepEqual(
    sessionsForProfile(sessions, dshProfile).map((item) => item.session_id),
    ["a1"],
  );
  assert.deepEqual(
    sessionsForProfile(sessions, "agent-b").map((item) => item.session_id),
    ["b1"],
  );
  assert.deepEqual(sessionsForProfile(sessions, "missing"), []);
});

test("profiles can be derived from unmatched session principals", () => {
  const sessions = [
    session({ principal: { kind: "ai", id: "agent-a", display_name: "助手" } }),
    session({ principal: { kind: "ai", id: "agent-b", display_name: "绘图助手" } }),
    session({ session_id: "a2", principal: { kind: "ai", id: "agent-a", display_name: "助手" } }),
  ];
  const created = agentProfilesFromSessions(sessions, [dshProfile], "2026-12-22T00:00:00Z");
  assert.equal(created.length, 1);
  assert.equal(created[0].principal_id, "agent-b");
  assert.equal(created[0].name, "绘图助手");
  assert.equal(created[0].created_at, "2026-12-22T00:00:00Z");

  const fresh = createProfileForPrincipal(
    { kind: "ai", id: "agent-new", display_name: "新助手" },
    [dshProfile],
    { clientPreset: "dsh", now: "2026-12-22T02:00:00Z" },
  );
  assert.equal(fresh.principal_id, "agent-new");
  assert.equal(fresh.name, "新助手");
  assert.equal(fresh.client_preset, "dsh");
  assert.equal(fresh.id, "agent");
});
