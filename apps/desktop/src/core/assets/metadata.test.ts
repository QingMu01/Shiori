import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildPatch,
  draftFromFields,
  isPatchEmpty,
  suggestionPatch,
  valueText,
  type MetadataDraft,
} from "./metadata.ts";
import type { MetadataFields } from "../types/index.ts";

function emptyDraft(): MetadataDraft {
  return {
    title: "",
    summary: "",
    description: "",
    category: "",
    series: "",
    notes: "",
    applicable_scenes: "",
    avoid_scenes: "",
    tags: "",
    relations: [],
  };
}

test("a draft mirrors the asset fields and lists become lines", () => {
  const fields: MetadataFields = {
    title: "向上爆发",
    tags: ["a", "b"],
    applicable_scenes: ["脚下", "受击"],
    relations: [{ kind: "derived_from", asset_id: "p" }],
  };
  const draft = draftFromFields(fields);
  assert.equal(draft.title, "向上爆发");
  assert.equal(draft.tags, "a\nb");
  assert.equal(draft.applicable_scenes, "脚下\n受击");
  assert.deepEqual(draft.relations, [{ kind: "derived_from", asset_id: "p" }]);
});

test("an unchanged draft produces an empty patch", () => {
  const fields: MetadataFields = { title: "t", tags: ["x"], notes: "n" };
  assert.equal(isPatchEmpty(buildPatch(draftFromFields(fields), fields)), true);
});

test("only changed, non-empty scalars are sent; blanking a scalar is not a change", () => {
  const draft = { ...emptyDraft(), title: "新标题", notes: "" };
  const patch = buildPatch(draft, { title: "旧标题", notes: "保留" });
  assert.deepEqual(patch, { title: "新标题" });
});

test("lists are replaced whole and tags become add/remove sets", () => {
  const draft = {
    ...emptyDraft(),
    applicable_scenes: "场景二\n场景三",
    tags: "b\n c \n\n",
  };
  const patch = buildPatch(draft, { applicable_scenes: ["场景一", "场景二"], tags: ["a", "b"] });
  assert.deepEqual(patch.applicable_scenes, ["场景二", "场景三"]);
  assert.deepEqual(patch.tags_add, ["c"]);
  assert.deepEqual(patch.tags_remove, ["a"]);
});

test("relations diff by (kind, asset_id) and derived_from is never removed", () => {
  const draft = {
    ...emptyDraft(),
    relations: [
      { kind: "variant_of" as const, asset_id: "new" },
      { kind: "references" as const, asset_id: "keep" },
    ],
  };
  const current: MetadataFields = {
    relations: [
      { kind: "references", asset_id: "keep" },
      { kind: "alternative_to", asset_id: "gone" },
      { kind: "derived_from", asset_id: "parent" },
    ],
  };
  const patch = buildPatch(draft, current);
  assert.deepEqual(patch.relations_add, [{ kind: "variant_of", asset_id: "new" }]);
  assert.deepEqual(patch.relations_remove, [{ kind: "alternative_to", asset_id: "gone" }]);
  // the caller's draft is not modified
  assert.equal(draft.relations.length, 2);
});

test("adding a relation that already exists yields no relations change", () => {
  const draft = { ...emptyDraft(), relations: [{ kind: "references" as const, asset_id: "x" }] };
  const patch = buildPatch(draft, { relations: [{ kind: "references", asset_id: "x" }] });
  assert.equal("relations_add" in patch, false);
  assert.equal("relations_remove" in patch, false);
});

test("suggestion patches only cover the requested fields", () => {
  const patch = suggestionPatch(
    { summary: "s", description: "d", tags: ["t1"], applicable_scenes: ["sc"], coverage: "full", frames_seen: [] },
    ["summary", "tags"],
  );
  assert.deepEqual(patch, { summary: "s", tags_add: ["t1"] });
});

test("valueText renders missing, lists and relations as plain text", () => {
  assert.equal(valueText(undefined), "（缺失）");
  assert.equal(valueText(null), "（缺失）");
  assert.equal(valueText([]), "（缺失）");
  assert.equal(valueText(["a", "b"]), "a、b");
  assert.equal(valueText([{ kind: "variant_of", asset_id: "1" }]), "variant_of→1");
  assert.equal(valueText("x"), "x");
  assert.equal(valueText(3), "3");
});
