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
  groupUploadAssets,
  isFrameImageUpload,
  isSupportedImportPath,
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

test("supported import paths accept any extension while still-image checks stay narrow", () => {
  assert.equal(isSupportedImportPath("a/b.png"), true);
  assert.equal(isSupportedImportPath("a/b.PNG"), true);
  assert.equal(isSupportedImportPath("a\\b.PnG"), true);
  assert.equal(isSupportedImportPath("a/b.jpg"), true);
  assert.equal(isSupportedImportPath("a/b.mov"), true);
  assert.equal(isSupportedImportPath("a/b.fx"), true);
  assert.equal(isSupportedImportPath("a/b.png.txt"), true);
  assert.equal(isSupportedImportPath("png"), false);
  assert.equal(fileExtension("/a/b.PNG"), ".png");
  assert.equal(fileExtension("/a/b"), "");
  assert.equal(isFrameImageUpload("hero.png"), true);
  assert.equal(isFrameImageUpload("hero.JPG"), true);
  assert.equal(isFrameImageUpload("hero.psd"), true);
  assert.equal(isFrameImageUpload("clip.mov"), false);
  assert.equal(isFrameImageUpload("model.model3.json"), false);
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
    valid: ["/a/one.png", "/a/two.PNG", "/a/readme.txt"],
    unsupported: [],
    duplicates: ["/a/one.png", "/a/readme.txt"],
  });
  const issues = importSelectionIssues(summary);
  assert.equal(issues.length, 1);
  assert.match(issues[0], /重复/);
  assert.match(importSelectionIssues(summarizeImportSelection([]))[0], /至少/);
  const noExtension = summarizeImportSelection(["/a/one.png", "/a/noext"]);
  assert.deepEqual(noExtension.unsupported, ["/a/noext"]);
  assert.match(importSelectionIssues(noExtension)[0], /扩展名/);
});

test("import limit hint matches the exposed batch and upload limits", () => {
  assert.equal(MAX_UPLOAD_BATCH_FILES, 100);
  assert.equal(MAX_UPLOAD_BATCH_BYTES, 512 * 1024 * 1024);
  assert.equal(MAX_IMPORT_FILES, 25_000);
  assert.equal(MAX_IMPORT_FILE_BYTES, 512 * 1024 * 1024);
  assert.equal(MAX_IMPORT_TOTAL_BYTES, 8 * 1024 * 1024 * 1024);
  assert.match(IMPORT_LIMIT_HINT, /100 个素材/);
  assert.match(IMPORT_LIMIT_HINT, /512 MiB/);
  assert.match(IMPORT_LIMIT_HINT, /512 MiB/);
  assert.match(IMPORT_LIMIT_HINT, /8 GiB/);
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

test("upload batches group package files into one asset and keep standalone files", () => {
  const assets = groupUploadAssets([
    {
      upload_id: "u1",
      files: [
        { path: "0001/model.model3.json", name: "model.model3.json", size_bytes: 10, package_id: "package-0001", role: "primary" },
        { path: "0001/textures/tex.png", name: "tex.png", size_bytes: 20, package_id: "package-0001", role: "texture" },
        { path: "0002-hero.png", name: "hero.png", size_bytes: 30 },
      ],
    },
  ]);
  assert.equal(assets.length, 2);
  assert.equal(assets[0].primary.name, "model.model3.json");
  assert.deepEqual(assets[0].extraFiles.map((file) => [file.name, file.role]), [["tex.png", "texture"]]);
  assert.equal(assets[1].primary.name, "hero.png");
  assert.deepEqual(assets[1].extraFiles, []);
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
  const nonFrame = { path: "model/model.model3.json", name: "model.model3.json", size_bytes: 12 };
  assert.deepEqual(
    buildImportManifestItemForUpload(nonFrame, structure, undefined, [
      { path: "0001/tex.png", name: "tex.png", size_bytes: 5, role: "texture" },
    ]),
    {
      source: "model/model.model3.json",
      files: [{ role: "texture", source: "0001/tex.png", name: "tex.png" }],
    },
  );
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
