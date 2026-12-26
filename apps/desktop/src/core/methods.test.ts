import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { CORE_METHODS, isCoreMethod } from "./methods.ts";

const rustSource = readFileSync(new URL("../../src-tauri/src/lib.rs", import.meta.url), "utf8");
// stop / restart issue `admin.shutdown` from the Core-process module, not from the command handlers
const coreProcessSource = readFileSync(new URL("../../src-tauri/src/core/mod.rs", import.meta.url), "utf8");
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

test("stage 3.1 content and retention methods are allowed", () => {
  const allowed = [
    "assets.import.plan",
    "assets.import.commit",
    "assets.frame_structure.detect",
    "assets.replace_content",
    "assets.set_frame_structure",
    "assets.move",
    "assets.trash",
    "assets.restore",
    "assets.restore_version",
    "admin.retention.get",
    "admin.retention.set",
    "admin.retention.purge",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
  assert.equal(isCoreMethod("admin.audit.read"), true);
  assert.equal(isCoreMethod("assets.update_metadata"), true);
});

test("stage 3.2/3.3 delivery, approval and operations methods are allowed", () => {
  const allowed = [
    "assets.export",
    "assets.save_as",
    "deliveries.list",
    "deliveries.get",
    "admin.approval.policy.get",
    "admin.approval.policy.set",
    "admin.approval.list",
    "admin.approval.get",
    "admin.approval.decide",
    "admin.approval.execute",
    "admin.approval.revoke",
    "admin.backup.create",
    "admin.backup.verify",
    "admin.backup.restore",
    "admin.maintenance.rebuild_index",
    "admin.jobs.diagnose",
    "admin.trash.list",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 4.1 capabilities, candidate-set, similarity and job cancel methods are allowed", () => {
  const allowed = [
    "session.capabilities",
    "candidates.create",
    "candidates.get",
    "candidates.update",
    "candidates.delete",
    "candidates.list",
    "candidates.preview",
    "candidates.update_metadata",
    "assets.find_similar",
    "jobs.cancel",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 4.3 rights and access-rule methods are allowed", () => {
  const allowed = [
    "assets.rights.get",
    "admin.rights.get",
    "admin.rights.revise",
    "admin.rights.backfill",
    "admin.rights.revert",
    "admin.access.rule.get",
    "admin.access.rule.list",
    "admin.access.rule.set",
    "admin.access.rule.delete",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 5.1 content query methods are allowed", () => {
  const allowed = [
    "content.formats",
    "content.inspect",
    "content.units",
    "content.read_unit",
    "content.preview",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 5.2 timed preview, audition and media index methods are allowed", () => {
  const allowed = [
    "previews.timed",
    "content.audition",
    "admin.media_index.submit",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 5.3 model preview method is allowed", () => {
  assert.equal(isCoreMethod("previews.model"), true);
});

test("stage 6.1 transfer methods are allowed", () => {
  const allowed = [
    "admin.transfer.preflight",
    "admin.transfer.export",
    "admin.transfer.import",
    "admin.transfer.finalize",
    "admin.transfer.status",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 6.2 tenant and search service methods are allowed", () => {
  const allowed = [
    "admin.tenant.get",
    "admin.tenant.set",
    "admin.tenant.ensure",
    "admin.search_service.get",
    "admin.search_service.set",
    "admin.search_service.sync",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("stage 6.3 collaboration and conflict merge methods are allowed", () => {
  const allowed = [
    "events.watch",
    "assets.merge_metadata",
    "assets.merge_frame_structure",
    "admin.conflict_decisions.list",
  ];
  for (const method of allowed) {
    assert.equal(isCoreMethod(method), true, method);
  }
});

test("shutdown and unexposed upload methods stay out of the whitelist", () => {
  const forbidden = [
    "admin.shutdown",
    "export_assets",
    "admin.upload_session.create",
    "admin.upload_session.list",
    "admin.upload_session.put",
    "admin.upload_session.seal",
    "admin.upload_session.cancel",
  ];
  for (const method of forbidden) {
    assert.equal(isCoreMethod(method), false, method);
  }
});

test("Core lifecycle operations are Tauri commands, not relayed Core methods", () => {
  for (const command of ["core_start", "core_stop", "core_restart"]) {
    assert.equal(isCoreMethod(command), false, command);
  }
  for (const command of ["core_start", "core_stop", "core_restart"]) {
    assert.match(rustSource, new RegExp(`\\b${command},`), command);
  }
  assert.match(coreProcessSource, /client\s*\.\s*admin_shutdown\(\)/);
});
