import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildMergeChoices,
  conflictValueText,
  initialConflictDecisions,
  manualValueText,
  parseManualValue,
} from "./metadataMerge.ts";
import type { MetadataMergeConflict } from "../types/index.ts";

const conflicts: MetadataMergeConflict[] = [
  { field: "title", base: "base", local: "mine", current: "theirs" },
  { field: "tags", base: ["a"], local: ["a", "b"], current: ["a", "c"] },
];

test("conflict drafts default to keeping the current authoritative value", () => {
  const drafts = initialConflictDecisions(conflicts);
  assert.equal(drafts.title.decision, "current");
  assert.equal(drafts.tags.decision, "current");
  assert.equal(drafts.tags.manual, '["a","c"]');
});

test("buildMergeChoices emits local/current choices without values", () => {
  const drafts = initialConflictDecisions(conflicts);
  drafts.title.decision = "local";
  const built = buildMergeChoices(conflicts, drafts);
  assert.equal(built.ok, true);
  if (!built.ok) return;
  assert.deepEqual(built.choices, [
    { field: "title", decision: "local" },
    { field: "tags", decision: "current" },
  ]);
});

test("manual choices carry parsed JSON values and reject invalid JSON", () => {
  const drafts = initialConflictDecisions(conflicts);
  drafts.title = { decision: "manual", manual: '"merged title"' };
  drafts.tags = { decision: "manual", manual: '["a","b","c"]' };
  const built = buildMergeChoices(conflicts, drafts);
  assert.equal(built.ok, true);
  if (!built.ok) return;
  assert.deepEqual(built.choices, [
    { field: "title", decision: "manual", value: "merged title" },
    { field: "tags", decision: "manual", value: ["a", "b", "c"] },
  ]);

  drafts.title.manual = "not json";
  const invalid = buildMergeChoices(conflicts, drafts);
  assert.equal(invalid.ok, false);
  if (invalid.ok) return;
  assert.match(invalid.error, /title/);
});

test("manual values parse JSON including null and report syntax errors", () => {
  assert.deepEqual(parseManualValue("null"), { ok: true, value: null });
  assert.deepEqual(parseManualValue("[\"x\"]"), { ok: true, value: ["x"] });
  assert.equal(parseManualValue("{").ok, false);
  assert.equal(manualValueText(undefined), "null");
  assert.equal(manualValueText("x"), '"x"');
});

test("conflict display keeps strings readable and marks missing values", () => {
  assert.equal(conflictValueText("hello"), "hello");
  assert.equal(conflictValueText(["a", "b"]), '["a","b"]');
  assert.equal(conflictValueText(undefined), "（缺失）");
});
