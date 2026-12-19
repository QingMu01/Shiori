import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { CORE_METHODS, isCoreMethod } from "./methods.ts";

const rustSource = readFileSync(new URL("../../src-tauri/src/lib.rs", import.meta.url), "utf8");
const viteConfig = readFileSync(new URL("../../vite.config.ts", import.meta.url), "utf8");

function rustWhitelist(): string[] {
  const start = rustSource.indexOf("const ALLOWED_METHODS: &[&str] = &[");
  assert.notEqual(start, -1, "ALLOWED_METHODS must exist in the Rust bridge");
  const end = rustSource.indexOf("];", start);
  const body = rustSource.slice(start, end);
  return [...body.matchAll(/"([a-z_.]+)"/g)].map((match) => match[1]);
}

test("the frontend whitelist equals the Rust bridge whitelist, in order", () => {
  assert.deepEqual([...CORE_METHODS], rustWhitelist());
  assert.equal(new Set(CORE_METHODS).size, CORE_METHODS.length);
});

test("the dev bridge shares the single whitelist instead of its own copy", () => {
  assert.match(viteConfig, /from "\.\/src\/core\/methods\.ts"/);
  assert.match(viteConfig, /CORE_METHODS/);
});

test("later-stage and destructive methods stay out of the whitelist", () => {
  const forbidden = [
    "admin.shutdown",
    "assets.import.plan",
    "assets.import.commit",
    "assets.replace_content",
    "assets.trash",
    "assets.restore",
  ];
  for (const method of forbidden) {
    assert.equal(isCoreMethod(method), false, method);
  }
  assert.equal(isCoreMethod("admin.audit.read"), true);
  assert.equal(isCoreMethod("assets.update_metadata"), true);
});
