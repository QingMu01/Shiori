import assert from "node:assert/strict";
import { test } from "node:test";

import {
  searchServiceEndpointLabel,
  searchServiceSnapshotSummary,
  searchServiceStateLabel,
} from "./searchService.ts";
import type { SearchServiceStatus } from "./types/index.ts";

function status(overrides: Partial<SearchServiceStatus> = {}): SearchServiceStatus {
  return {
    enabled: false,
    snapshot_path: "/tmp/library/derived/search_service/snapshot.json",
    snapshot_exists: false,
    snapshot_valid: false,
    snapshot_document_count: 0,
    current_index_generation: 4,
    snapshot_in_sync: false,
    ...overrides,
  };
}

test("search service state and endpoint labels fall back when unset", () => {
  assert.equal(searchServiceStateLabel(status()), "已关闭");
  assert.equal(searchServiceStateLabel(status({ enabled: true })), "已启用");
  assert.equal(searchServiceEndpointLabel(status()), "未配置");
  assert.equal(searchServiceEndpointLabel(status({ endpoint: "127.0.0.1:41888" })), "127.0.0.1:41888");
});

test("search service snapshot summary distinguishes missing, invalid and stale snapshots", () => {
  assert.equal(searchServiceSnapshotSummary(status()), "快照未生成");
  assert.equal(
    searchServiceSnapshotSummary(status({ snapshot_exists: true })),
    "快照无效",
  );
  assert.equal(
    searchServiceSnapshotSummary(
      status({ snapshot_exists: true, snapshot_valid: true, snapshot_index_generation: 3 }),
    ),
    "快照不同步（快照代次 3 / 当前 4）",
  );
  assert.equal(
    searchServiceSnapshotSummary(
      status({
        snapshot_exists: true,
        snapshot_valid: true,
        snapshot_in_sync: true,
        snapshot_document_count: 7,
      }),
    ),
    "快照同步（7 条文档）",
  );
});
