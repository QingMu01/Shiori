import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildTrashRestoreParams,
  emptySearchParams,
  formatPlacement,
  formatTrashCountdown,
  libraryNameFromPath,
} from "./library.ts";

test("library names come from the last path segment across separators", () => {
  assert.equal(libraryNameFromPath("/home/me/Shiori/library"), "library");
  assert.equal(libraryNameFromPath("/home/me/Shiori/library/"), "library");
  assert.equal(libraryNameFromPath("C:\\Users\\me\\素材库\\"), "素材库");
  assert.equal(libraryNameFromPath("D:/art/./packs//"), "packs");
  assert.equal(libraryNameFromPath("/"), "素材库");
  assert.equal(libraryNameFromPath("C:\\"), "素材库");
  assert.equal(libraryNameFromPath("   "), "素材库");
  assert.equal(libraryNameFromPath(null), "素材库");
});

test("empty search requests all active assets with contact-sheet previews", () => {
  assert.deepEqual(emptySearchParams(), {
    filters: {},
    limit: 24,
    preview: { kind: "contact_sheet", background: "checkerboard", columns: 4 },
  });
  assert.equal(emptySearchParams(48).limit, 48);
});

test("trash countdown switches units and reports expiry", () => {
  const now = "2026-12-20T00:00:00Z";
  assert.equal(formatTrashCountdown("2026-12-26T12:00:00Z", now), "剩余 6 天 12 小时");
  assert.equal(formatTrashCountdown("2026-12-21T00:00:00Z", now), "剩余 1 天");
  assert.equal(formatTrashCountdown("2026-12-20T03:30:00Z", now), "剩余 3 小时 30 分钟");
  assert.equal(formatTrashCountdown("2026-12-20T02:00:00Z", now), "剩余 2 小时");
  assert.equal(formatTrashCountdown("2026-12-20T00:05:00Z", now), "剩余 5 分钟");
  assert.equal(formatTrashCountdown("2026-12-20T00:00:30Z", now), "即将清除");
  assert.equal(formatTrashCountdown("2026-12-19T23:59:00Z", now), "已到期，等待清除");
  assert.equal(formatTrashCountdown("not-a-date", now), "未知");
  assert.equal(formatTrashCountdown("", now), "未知");
});

test("placement formatting maps root to a human label", () => {
  assert.equal(formatPlacement({ path: "/" }), "根目录");
  assert.equal(formatPlacement({ path: "/characters/hero" }), "/characters/hero");
  assert.equal(formatPlacement(" /props "), "/props");
  assert.equal(formatPlacement(undefined), "—");
});

test("trash restore params apply optional target placement only when given", () => {
  assert.deepEqual(buildTrashRestoreParams(["a", " ", "b"]), {
    items: [{ asset_id: "a" }, { asset_id: "b" }],
  });
  assert.deepEqual(buildTrashRestoreParams(["a", "b"], " /restored "), {
    items: [
      { asset_id: "a", placement: { path: "/restored" } },
      { asset_id: "b", placement: { path: "/restored" } },
    ],
  });
  assert.deepEqual(buildTrashRestoreParams([{ asset_id: "a", placement: "/one" }, { asset_id: "b" }], "/two"), {
    items: [
      { asset_id: "a", placement: { path: "/one" } },
      { asset_id: "b", placement: { path: "/two" } },
    ],
  });
});
