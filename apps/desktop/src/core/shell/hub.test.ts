import assert from "node:assert/strict";
import { test } from "node:test";

import {
  hubCoverageSummary,
  hubLibraryTitle,
  hubSearchNoteLabel,
  hubSourceLabel,
} from "./hub.ts";

test("hub library titles show the alias with an optional display name", () => {
  assert.equal(hubLibraryTitle({ alias: "alpha", name: "主素材库" }), "主素材库（alpha）");
  assert.equal(hubLibraryTitle({ alias: "alpha", name: "  " }), "alpha");
  assert.equal(hubLibraryTitle({ alias: "alpha", name: null }), "alpha");
});

test("hub coverage summary distinguishes full, partial and empty selections", () => {
  assert.equal(hubCoverageSummary({ requested: 0, online: 0, offline: 0, partial: false, libraries: [] }), "未请求素材库");
  assert.equal(
    hubCoverageSummary({ requested: 2, online: 2, offline: 0, partial: false, libraries: [] }),
    "请求 2 个库：在线 2，离线 0",
  );
  assert.equal(
    hubCoverageSummary({ requested: 2, online: 1, offline: 1, partial: true, libraries: [] }),
    "请求 2 个库：在线 1，离线 1（部分覆盖）",
  );
});

test("hub notes explain RRF, mixed model spaces, offline sets and per-library caps", () => {
  assert.equal(hubSearchNoteLabel("hub_rrf_merge"), "按库排名 RRF 合并");
  assert.equal(hubSearchNoteLabel("mixed_model_spaces"), "跨模型空间仅按排名合并，不比较原始分数");
  assert.equal(hubSearchNoteLabel("all_libraries_offline"), "全部已注册库离线，未返回结果");
  assert.equal(hubSearchNoteLabel("library_result_limit:alpha"), "库 alpha 的结果达到单库上限");
  assert.equal(hubSearchNoteLabel("custom"), "custom");
});

test("hub result source labels include the library name when available", () => {
  assert.equal(hubSourceLabel({ library_alias: "beta", library_name: "备选库" }), "备选库（beta）");
  assert.equal(hubSourceLabel({ library_alias: "beta", library_name: null }), "beta");
});
