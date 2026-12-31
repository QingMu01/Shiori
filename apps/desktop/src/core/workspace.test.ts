import assert from "node:assert/strict";
import { test } from "node:test";

import {
  activeLibraryDisplayName,
  findWorkspaceLibrary,
  joinChildPath,
  libraryContextKey,
  libraryHandoffMatches,
  libraryScopedKey,
  resolveActiveWorkspaceLibrary,
  resolveApprovalTargetLibrary,
  resolveImportTargetLibrary,
  resolveWorkspaceSearchTarget,
  uploadProgressMatchesLibrary,
  viewContextKey,
  workspaceLibraryLabel,
} from "./workspace.ts";
import type { WorkspaceRecord, WorkspaceStatus } from "./types/index.ts";

function workspace(overrides: Partial<WorkspaceRecord> = {}): WorkspaceRecord {
  return {
    id: "ws-main",
    name: "主力工作区",
    tenant_id: "default",
    libraries: [
      { library_alias: "main", library_id: "lib-a" },
      { library_alias: "extra", library_id: "lib-b" },
    ],
    default_library: "extra",
    created_at: "2026-12-30T00:00:00Z",
    updated_at: "2026-12-30T00:00:00Z",
    ...overrides,
  };
}

function status(workspaceId = "ws-main"): WorkspaceStatus {
  return {
    workspace_id: workspaceId,
    name: "主力工作区",
    tenant_id: "default",
    default_library: "extra",
    libraries: [
      {
        alias: "main",
        library_id: "lib-a",
        name: "素材库 A",
        default: false,
        online: true,
        library_path: "/libs/a",
        runtime_dir: "/run/a",
        core_online: true,
        core_owned: true,
        core_active: false,
      },
      {
        alias: "extra",
        library_id: "lib-b",
        name: "素材库 B",
        default: true,
        online: false,
        library_path: "/libs/b",
        runtime_dir: "/run/b",
        core_online: false,
        core_owned: false,
        core_active: false,
      },
    ],
  };
}

test("library context and cache keys are isolated per workspace and library", () => {
  assert.equal(libraryContextKey(null), "default");
  assert.equal(libraryContextKey("  lib-a "), "lib-a");
  assert.notEqual(libraryContextKey("lib-a"), libraryContextKey("lib-b"));
  assert.equal(libraryScopedKey("lib-a", "facets", "tags"), "lib-a:facets:tags");
  assert.equal(libraryScopedKey(null, "collection", "c1"), "default:collection:c1");
  assert.equal(viewContextKey("ws-1", "lib-a"), "ws-1:lib-a");
  assert.notEqual(viewContextKey("ws-1", "lib-a"), viewContextKey("ws-2", "lib-a"));
  assert.notEqual(viewContextKey("ws-1", "lib-a"), viewContextKey("ws-1", "lib-b"));
  assert.equal(viewContextKey(null, null), "single:default");
});

test("active workspace library prefers the stored choice, then default, then first member", () => {
  const ws = workspace();
  const live = status();
  assert.equal(resolveActiveWorkspaceLibrary(ws, live, "main")?.library_id, "lib-a");
  assert.equal(resolveActiveWorkspaceLibrary(ws, live, "lib-b")?.library_id, "lib-b");
  assert.equal(resolveActiveWorkspaceLibrary(ws, live, "missing")?.library_id, "lib-b");
  assert.equal(resolveActiveWorkspaceLibrary(ws, null, null)?.library_id, "lib-b");
  assert.equal(
    resolveActiveWorkspaceLibrary(
      ws,
      live,
      null,
    )?.alias,
    "extra",
  );
  assert.equal(
    resolveActiveWorkspaceLibrary(workspace({ default_library: "gone" }), null, "gone")?.library_id,
    "lib-a",
  );
  assert.equal(resolveActiveWorkspaceLibrary(null, null, null), null);
  assert.equal(findWorkspaceLibrary(live, "lib-a")?.alias, "main");
  assert.equal(findWorkspaceLibrary(live, "nope"), null);
  assert.equal(workspaceLibraryLabel({ alias: "main", name: "素材库 A" }), "素材库 A（main）");
  assert.equal(workspaceLibraryLabel({ alias: "main", name: null }), "main");
  assert.equal(workspaceLibraryLabel(null), "未选择素材库");
});

test("workspace search hits route to their owning member library", () => {
  const live = status();
  const target = resolveWorkspaceSearchTarget(live, "lib-a");
  assert.deepEqual(
    target && { alias: target.alias, id: target.library_id, name: target.name, online: target.online },
    { alias: "main", id: "lib-a", name: "素材库 A", online: true },
  );
  assert.equal(resolveWorkspaceSearchTarget(live, "lib-other"), null);
  assert.equal(resolveWorkspaceSearchTarget(null, "lib-a"), null);
});

test("import target resolution pins a started wizard and otherwise uses the active/connected library", () => {
  assert.deepEqual(
    resolveImportTargetLibrary({ wizardLibraryId: "lib-a", activeLibraryId: "lib-b" }),
    { libraryId: "lib-a", error: null },
  );
  assert.deepEqual(resolveImportTargetLibrary({ activeLibraryId: "lib-b" }), {
    libraryId: "lib-b",
    error: null,
  });
  assert.deepEqual(resolveImportTargetLibrary({ connectedLibraryId: "lib-c" }), {
    libraryId: "lib-c",
    error: null,
  });
  assert.deepEqual(resolveImportTargetLibrary({ activeLibraryId: "  " }), {
    libraryId: null,
    error: "missing_target_library",
  });
});

test("upload progress events are filtered by target library while legacy events still match", () => {
  assert.equal(uploadProgressMatchesLibrary("lib-a", "lib-a"), true);
  assert.equal(uploadProgressMatchesLibrary("lib-b", "lib-a"), false);
  assert.equal(uploadProgressMatchesLibrary(undefined, "lib-a"), true);
  assert.equal(uploadProgressMatchesLibrary("", "lib-a"), true);
  assert.equal(uploadProgressMatchesLibrary("lib-a", null), false);
});

test("approval target resolution follows active library and flags stale detail scopes", () => {
  assert.deepEqual(
    resolveApprovalTargetLibrary({ activeLibraryId: "lib-a", detailLibraryId: "lib-a" }),
    { libraryId: "lib-a", stale: false },
  );
  assert.deepEqual(
    resolveApprovalTargetLibrary({ activeLibraryId: "lib-a", detailLibraryId: "lib-b" }),
    { libraryId: "lib-a", stale: true },
  );
  assert.deepEqual(resolveApprovalTargetLibrary({ connectedLibraryId: "lib-c" }), {
    libraryId: "lib-c",
    stale: false,
  });
});

test("navigation handoffs only match their captured library", () => {
  assert.equal(libraryHandoffMatches("lib-a", "lib-a"), true);
  assert.equal(libraryHandoffMatches(null, "lib-a"), true);
  assert.equal(libraryHandoffMatches("", "lib-a"), true);
  assert.equal(libraryHandoffMatches("lib-a", "lib-b"), false);
  assert.equal(libraryHandoffMatches("lib-a", null), false);
});

test("display helpers and child path joining stay platform aware", () => {
  assert.equal(
    activeLibraryDisplayName({ workspaceLibraryName: "素材库 A", alias: "main", libraryPath: "/libs/a" }),
    "素材库 A",
  );
  assert.equal(activeLibraryDisplayName({ alias: "main", libraryPath: "/libs/a" }), "main");
  assert.equal(activeLibraryDisplayName({ libraryPath: "/libs/a" }), "a");
  assert.equal(joinChildPath("/home/user/Shiori", "Assets"), "/home/user/Shiori/Assets");
  assert.equal(joinChildPath("C:\\Users\\me", "Assets", "windows"), "C:\\Users\\me\\Assets");
  assert.equal(joinChildPath("/home/user/Shiori/", "Assets"), "/home/user/Shiori/Assets");
  assert.equal(joinChildPath("", "Assets"), "Assets");
});
