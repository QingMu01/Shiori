import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildMcpConfigPayload,
  desktopInfo,
  importUploadPrepare,
  isDesktopAvailable,
  libraryOpen,
  loadPreferences,
  mcpConfigInstall,
  mcpConfigPreview,
  pickDirectory,
  pickFile,
  pickFiles,
  savePreferences,
  saveTextFile,
  subscribeImportUploadProgress,
} from "./desktop.ts";
import { normalizeError } from "../transport.ts";

test("outside Tauri preferences fall back and pickers are inert", async () => {
  assert.equal(isDesktopAvailable(), false);
  assert.deepEqual(await loadPreferences(), {
    version: 2,
    last_library: null,
    last_runtime_dir: null,
    last_workspace: null,
    active_library_by_workspace: {},
    recent_libraries: [],
    agents: [],
    hints: {},
    mcp_bin_override: null,
  });
  const saved = await savePreferences({
    version: 2,
    last_library: "/libs/demo",
    last_runtime_dir: null,
    last_workspace: "ws-main",
    active_library_by_workspace: { "ws-main": "lib-a" },
    recent_libraries: [],
    agents: [],
    hints: {},
    mcp_bin_override: null,
  });
  assert.equal(saved.last_library, "/libs/demo");
  assert.equal(saved.last_workspace, "ws-main");
  assert.deepEqual(saved.active_library_by_workspace, { "ws-main": "lib-a" });
  assert.equal(await pickDirectory(), null);
  assert.equal(await pickFile(), null);
  assert.deepEqual(await pickFiles(), []);
  assert.equal(await saveTextFile({ defaultName: "a.json", contents: "{}" }), null);
  const unlisten = await subscribeImportUploadProgress(() => undefined);
  assert.equal(typeof unlisten, "function");
  unlisten();
});

test("desktop-only commands reject with structured reasons outside Tauri", async () => {
  const reasonOf = (error: unknown) => normalizeError(error).details.reason;
  await assert.rejects(
    () => desktopInfo(),
    (error: unknown) => reasonOf(error) === "desktop_unavailable",
  );
  await assert.rejects(
    () => libraryOpen("/libs/demo"),
    (error: unknown) => reasonOf(error) === "no_transport",
  );
  await assert.rejects(
    () => importUploadPrepare({ paths: ["/tmp/a.png"] }),
    (error: unknown) => reasonOf(error) === "desktop_unavailable",
  );
  await assert.rejects(
    () => mcpConfigInstall({ configPath: "/tmp/config.json", entry: { command: "shiori-mcp", args: [], env: {} } }),
    (error: unknown) => reasonOf(error) === "desktop_unavailable",
  );
  await assert.rejects(
    () => mcpConfigPreview({ configPath: "/tmp/config.json", entry: { command: "shiori-mcp", args: [], env: {} } }),
    (error: unknown) => reasonOf(error) === "desktop_unavailable",
  );
});

test("MCP config preview/install payload defaults serverKey to shiori and preserves workspace keys", () => {
  const entry = { command: "shiori-mcp", args: [], env: {} };
  const legacy = buildMcpConfigPayload({ configPath: "  /tmp/config.json  ", entry });
  assert.deepEqual(legacy, {
    configPath: "/tmp/config.json",
    entry,
    serverKey: "shiori",
  });
  const blank = buildMcpConfigPayload({ configPath: "/tmp/config.json", entry, serverKey: "   " });
  assert.equal(blank.serverKey, "shiori");
  const workspace = buildMcpConfigPayload({
    configPath: "/tmp/config.json",
    entry,
    serverKey: "  shiori-ws-main-agent-helper ",
  });
  assert.equal(workspace.serverKey, "shiori-ws-main-agent-helper");
  assert.equal(workspace.entry, entry);
});
