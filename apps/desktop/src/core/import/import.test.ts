import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildImportManifestItem,
  buildPreviewOptions,
  defaultImportManifestForm,
} from "./import.ts";

test("manifest item trims inputs, drops empty metadata and splits tags", () => {
  const form = defaultImportManifestForm();
  form.source = " a/upward_burst.png ";
  form.title = " 向上爆发 ";
  form.summary = "  ";
  form.description = "序列描述";
  form.tags = "向上爆发, 灰白\n爆发";
  form.placement = " /effects/burst ";
  form.files = [
    { role: "texture", source: " a/tex.png ", name: " tex.png " },
    { role: "attachment", source: "  ", name: "" },
  ];
  const item = buildImportManifestItem(form, { mode: "single" });
  assert.deepEqual(item, {
    source: "a/upward_burst.png",
    files: [{ role: "texture", source: "a/tex.png", name: "tex.png" }],
    metadata: {
      title: "向上爆发",
      description: "序列描述",
      tags: ["向上爆发", "灰白", "爆发"],
    },
    placement: { path: "/effects/burst" },
    frame_structure: { mode: "single" },
  });
});

test("an empty manifest form sends source, default placement and frame structure only", () => {
  const item = buildImportManifestItem(defaultImportManifestForm(), {
    mode: "grid",
    grid: { columns: 1, rows: 1, origin: [0, 0], cell: [8, 8], gap: [0, 0], order: "row_major" },
    sequences: [{ name: "default", frames: ["f00"], fps: 12, loop: false }],
  });
  assert.deepEqual(item, {
    source: "",
    placement: { path: "/" },
    frame_structure: {
      mode: "grid",
      grid: { columns: 1, rows: 1, origin: [0, 0], cell: [8, 8], gap: [0, 0], order: "row_major" },
      sequences: [{ name: "default", frames: ["f00"], fps: 12, loop: false }],
    },
  });
});

test("preview options include parsed columns and omit blank columns", () => {
  assert.deepEqual(buildPreviewOptions("dark", " 6 "), { background: "dark", columns: 6 });
  assert.deepEqual(buildPreviewOptions("light", ""), { background: "light" });
  assert.deepEqual(buildPreviewOptions("checkerboard", "abc"), { background: "checkerboard" });
  assert.deepEqual(buildPreviewOptions("checkerboard", "0"), { background: "checkerboard", columns: 0 });
  assert.deepEqual(buildPreviewOptions("light", "4", false), {
    background: "light",
    columns: 4,
    render_previews: false,
  });
});
