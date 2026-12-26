import assert from "node:assert/strict";
import { test } from "node:test";

import {
  desktopInfo,
  importUploadPrepare,
  isDesktopAvailable,
  libraryOpen,
  loadPreferences,
  mcpConfigInstall,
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
    last_library: null,
    last_runtime_dir: null,
    recent_libraries: [],
    agents: [],
    hints: {},
  });
  const saved = await savePreferences({
    last_library: "/libs/demo",
    last_runtime_dir: null,
    recent_libraries: [],
    agents: [],
    hints: {},
  });
  assert.equal(saved.last_library, "/libs/demo");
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
});
