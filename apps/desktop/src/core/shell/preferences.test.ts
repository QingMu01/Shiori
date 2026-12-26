import assert from "node:assert/strict";
import { test } from "node:test";

import {
  MAX_RECENT_LIBRARIES,
  applyPreferencesPatch,
  emptyPreferences,
  normalizePreferences,
  recordRecentLibraryIn,
  removeAgentProfileIn,
  removeRecentLibraryIn,
  setHintIn,
  upsertAgentProfileIn,
} from "./preferences.ts";
import type { AgentProfile, Preferences, RecentLibrary } from "../types/index.ts";

function recent(path: string, time: string, extra: Partial<RecentLibrary> = {}): RecentLibrary {
  return { path, name: path.split("/").pop() ?? "素材库", last_opened_at: time, ...extra };
}

function profile(overrides: Partial<AgentProfile> = {}): AgentProfile {
  return {
    id: "agent-helper",
    name: "助手",
    principal_id: "agent-helper",
    client_preset: "dsh",
    created_at: "2026-12-01T00:00:00Z",
    ...overrides,
  };
}

test("normalizePreferences repairs missing and malformed fields", () => {
  assert.deepEqual(normalizePreferences(null), emptyPreferences());
  const normalized = normalizePreferences({
    last_library: "  /libs/demo  ",
    last_runtime_dir: "",
    recent_libraries: [
      { path: "/libs/old", last_opened_at: "2026-12-01T00:00:00Z" },
      { path: "", name: "bad" },
      { path: "/libs/new", name: "新库", runtime_dir: "/run/new", last_opened_at: "2026-12-02T00:00:00Z" },
    ],
    agents: [
      { id: "a", name: "A", principal_id: "p-a", client_preset: "dsh", created_at: "t1", transport: "http" },
      { id: "a", name: "duplicate", principal_id: "p-a" },
      { name: "missing principal" },
    ],
    hints: { seen: true, bad: "yes", " ": true },
  });
  assert.equal(normalized.last_library, "/libs/demo");
  assert.equal(normalized.last_runtime_dir, null);
  assert.deepEqual(
    normalized.recent_libraries.map((entry) => entry.path),
    ["/libs/new", "/libs/old"],
  );
  assert.equal(normalized.recent_libraries[1].name, "old");
  assert.equal(normalized.agents.length, 1);
  assert.equal(normalized.agents[0].transport, "http");
  assert.deepEqual(normalized.hints, { seen: true });
});

test("recent libraries dedupe by path, sort newest first and cap at eight", () => {
  const entries: RecentLibrary[] = [];
  for (let index = 0; index < 10; index += 1) {
    entries.push(recent(`/libs/${index}`, `2026-12-${String(index + 1).padStart(2, "0")}T00:00:00Z`));
  }
  entries.push(recent("/libs/5", "2026-12-30T00:00:00Z", { name: "最新名称" }));
  const normalized = normalizePreferences({ recent_libraries: entries });
  assert.equal(normalized.recent_libraries.length, MAX_RECENT_LIBRARIES);
  assert.equal(normalized.recent_libraries[0].path, "/libs/5");
  assert.equal(normalized.recent_libraries[0].name, "最新名称");
  assert.equal(new Set(normalized.recent_libraries.map((entry) => entry.path)).size, MAX_RECENT_LIBRARIES);
});

test("recording a recent library preserves existing name and runtime unless replaced", () => {
  const start: Preferences = {
    ...emptyPreferences(),
    recent_libraries: [recent("/libs/demo", "2026-12-01T00:00:00Z", { name: "自定义名称", runtime_dir: "/run/demo" })],
  };
  const updated = recordRecentLibraryIn(start, "/libs/demo", undefined, undefined, "2026-12-20T10:00:00Z");
  assert.equal(updated.last_library, "/libs/demo");
  assert.equal(updated.last_runtime_dir, "/run/demo");
  assert.equal(updated.recent_libraries[0].name, "自定义名称");
  assert.equal(updated.recent_libraries[0].runtime_dir, "/run/demo");
  assert.equal(updated.recent_libraries[0].last_opened_at, "2026-12-20T10:00:00Z");

  const renamed = recordRecentLibraryIn(updated, "/libs/demo", "新名称", "/run/new", "2026-12-21T10:00:00Z");
  assert.equal(renamed.last_runtime_dir, "/run/new");
  assert.equal(renamed.recent_libraries[0].name, "新名称");
  assert.equal(renamed.recent_libraries[0].runtime_dir, "/run/new");

  const added = recordRecentLibraryIn(updated, "/libs/other", undefined, "/run/other", "2026-12-22T10:00:00Z");
  assert.equal(added.recent_libraries[0].path, "/libs/other");
  assert.equal(added.recent_libraries[0].name, "other");
  assert.equal(start.recent_libraries.length, 1, "inputs must not be mutated");
});

test("removing the recent library clears last_library only when it matches", () => {
  const start: Preferences = {
    ...emptyPreferences(),
    last_library: "/libs/a",
    recent_libraries: [recent("/libs/a", "2026-12-02T00:00:00Z"), recent("/libs/b", "2026-12-01T00:00:00Z")],
  };
  const removed = removeRecentLibraryIn(start, "/libs/a");
  assert.equal(removed.last_library, null);
  assert.deepEqual(removed.recent_libraries.map((entry) => entry.path), ["/libs/b"]);
  const other = removeRecentLibraryIn(start, "/libs/b");
  assert.equal(other.last_library, "/libs/a");
  assert.equal(other.recent_libraries.length, 1);
});

test("agent profiles upsert by id or principal id and remove by either", () => {
  const start: Preferences = { ...emptyPreferences(), agents: [profile()] };
  const renamed = upsertAgentProfileIn(start, profile({ name: "新助手" }));
  assert.equal(renamed.agents.length, 1);
  assert.equal(renamed.agents[0].name, "新助手");

  const added = upsertAgentProfileIn(renamed, profile({ id: "agent-other", principal_id: "p-other", name: "另一个" }));
  assert.equal(added.agents.length, 2);

  assert.equal(removeAgentProfileIn(added, "p-other").agents.length, 1);
  assert.equal(removeAgentProfileIn(added, "agent-helper").agents.length, 1);
  assert.equal(removeAgentProfileIn(added, "missing").agents.length, 2);
  assert.equal(start.agents.length, 1, "inputs must not be mutated");
});

test("hints and patches produce new normalized preferences", () => {
  const start = emptyPreferences();
  const hinted = setHintIn(start, "connect-ai", true);
  assert.deepEqual(hinted.hints, { "connect-ai": true });
  assert.deepEqual(start.hints, {});
  const patched = applyPreferencesPatch(hinted, { last_library: "/libs/demo", last_runtime_dir: null });
  assert.equal(patched.last_library, "/libs/demo");
  assert.deepEqual(patched.hints, { "connect-ai": true });
  const unchanged = applyPreferencesPatch(patched, { last_library: undefined });
  assert.equal(unchanged.last_library, "/libs/demo");
});
