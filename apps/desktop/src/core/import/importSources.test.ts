import assert from "node:assert/strict";
import { test } from "node:test";

import {
  batchItemOffset,
  buildImportManifestItemForUpload,
  defaultAssetTitle,
  fileExtension,
  flattenUploadBatches,
  IMPORT_LIMIT_HINT,
  importSelectionIssues,
  isSupportedImagePath,
  MAX_IMPORT_FILES,
  MAX_IMPORT_FILE_BYTES,
  MAX_IMPORT_TOTAL_BYTES,
  MAX_UPLOAD_BATCH_BYTES,
  MAX_UPLOAD_BATCH_FILES,
  normalizeImportMetadata,
  summarizeImportSelection,
} from "./importSources.ts";
import type { ImportUploadFile } from "../types/index.ts";

const uploadFile: ImportUploadFile = {
  path: "hero_walk.png",
  size_bytes: 1024,
  sha256: "abc",
};

test("default asset titles strip directories and the final extension", () => {
  assert.equal(defaultAssetTitle("hero.png"), "hero");
  assert.equal(defaultAssetTitle("/tmp/art/hero.walk.PNG"), "hero.walk");
  assert.equal(defaultAssetTitle("C:\\Users\\me\\素材.png"), "素材");
  assert.equal(defaultAssetTitle(".hidden"), ".hidden");
  assert.equal(defaultAssetTitle(""), "未命名素材");
  assert.equal(defaultAssetTitle("/"), "未命名素材");
});

test("supported image checks are case-insensitive PNG only", () => {
  assert.equal(isSupportedImagePath("a/b.png"), true);
  assert.equal(isSupportedImagePath("a/b.PNG"), true);
  assert.equal(isSupportedImagePath("a\\b.PnG"), true);
  assert.equal(isSupportedImagePath("a/b.jpg"), false);
  assert.equal(isSupportedImagePath("a/b.png.txt"), false);
  assert.equal(isSupportedImagePath("png"), false);
  assert.equal(fileExtension("/a/b.PNG"), ".png");
  assert.equal(fileExtension("/a/b"), "");
});

test("selection summary separates valid, unsupported and duplicates", () => {
  const summary = summarizeImportSelection([
    " /a/one.png ",
    "/a/two.PNG",
    "/a/one.png",
    "/a/readme.txt",
    "",
    "/a/readme.txt",
  ]);
  assert.deepEqual(summary, {
    total: 5,
    valid: ["/a/one.png", "/a/two.PNG"],
    unsupported: ["/a/readme.txt"],
    duplicates: ["/a/one.png"],
  });
  const issues = importSelectionIssues(summary);
  assert.equal(issues.length, 2);
  assert.match(issues[0], /PNG/);
  assert.match(issues[1], /重复/);
  assert.match(importSelectionIssues(summarizeImportSelection([]))[0], /至少/);
});

test("import limit hint matches the exposed batch and upload limits", () => {
  assert.equal(MAX_UPLOAD_BATCH_FILES, 100);
  assert.equal(MAX_UPLOAD_BATCH_BYTES, 256 * 1024 * 1024);
  assert.equal(MAX_IMPORT_FILES, 1000);
  assert.equal(MAX_IMPORT_FILE_BYTES, 64 * 1024 * 1024);
  assert.equal(MAX_IMPORT_TOTAL_BYTES, 2 * 1024 * 1024 * 1024);
  assert.match(IMPORT_LIMIT_HINT, /100 个文件/);
  assert.match(IMPORT_LIMIT_HINT, /64 MiB/);
  assert.match(IMPORT_LIMIT_HINT, /256 MiB/);
  assert.match(IMPORT_LIMIT_HINT, /2 GiB/);
});

test("upload batches flatten in order and expose stable offsets", () => {
  const batches = [
    {
      upload_id: "u1",
      files: [
        { path: "0001-a.png", name: "a.png", size_bytes: 1 },
        { path: "0002-b.png", name: "b.png", size_bytes: 2 },
      ],
    },
    {
      upload_id: "u2",
      files: [{ path: "0001-c.png", name: "c.png", size_bytes: 3 }],
    },
  ];
  assert.deepEqual(
    flattenUploadBatches(batches).map((entry) => [entry.batchIndex, entry.file.name]),
    [
      [0, "a.png"],
      [0, "b.png"],
      [1, "c.png"],
    ],
  );
  assert.equal(batchItemOffset(batches, 0), 0);
  assert.equal(batchItemOffset(batches, 1), 2);
  assert.equal(batchItemOffset(batches, 2), 3);
});

test("metadata normalization trims, dedupes and drops blanks", () => {
  assert.equal(normalizeImportMetadata(undefined), undefined);
  assert.equal(normalizeImportMetadata({ title: "  " }), undefined);
  assert.deepEqual(
    normalizeImportMetadata({
      title: " 主角 ",
      summary: " ",
      description: "描述",
      tags: [" 动作 ", "动作", "  "],
      applicable_scenes: [" 室内 ", "室外"],
      notes: " 备注 ",
    }),
    {
      title: "主角",
      description: "描述",
      notes: "备注",
      applicable_scenes: ["室内", "室外"],
      tags: ["动作"],
    },
  );
});

test("upload manifest items use the upload path and preserve frame structure", () => {
  const structure = { mode: "single" as const };
  assert.deepEqual(buildImportManifestItemForUpload(uploadFile, structure), {
    source: "hero_walk.png",
    frame_structure: structure,
  });
  const withMeta = buildImportManifestItemForUpload(uploadFile, structure, {
    title: " 行走 ",
    tags: ["角色", "角色", ""],
  });
  assert.deepEqual(withMeta, {
    source: "hero_walk.png",
    frame_structure: structure,
    metadata: { title: "行走", tags: ["角色"] },
  });
});
