import assert from "node:assert/strict";
import { test } from "node:test";

import { hasRetryableFailures, retryFailedHint } from "./analysis.ts";

const base = {
  failed_assets: 0,
  partial_assets: 0,
  units_failed: 0,
  units_unknown: 0,
};

test("quick retry stays disabled for partial coverage without failed units", () => {
  assert.equal(hasRetryableFailures(base), false);
  assert.equal(hasRetryableFailures({ ...base, partial_assets: 2 }), false);
  assert.equal(retryFailedHint({ ...base, partial_assets: 2 }), "当前范围没有失败的单元");
});

test("quick retry is enabled by failed assets or failed units in partial assets", () => {
  assert.equal(hasRetryableFailures({ ...base, failed_assets: 1 }), true);
  assert.equal(
    hasRetryableFailures({ ...base, partial_assets: 1, units_failed: 1 }),
    true,
  );
  assert.equal(
    hasRetryableFailures({ ...base, partial_assets: 1, units_unknown: 1 }),
    true,
  );
});

test("retry hint names failed assets, failed units and partial coverage", () => {
  assert.equal(
    retryFailedHint({ ...base, partial_assets: 1, units_failed: 1 }),
    "仅重试部分完成资产中的失败项（失败单元 1）",
  );
  assert.equal(
    retryFailedHint({
      ...base,
      failed_assets: 2,
      partial_assets: 1,
      units_failed: 2,
      units_unknown: 1,
    }),
    "仅重试失败项（失败资产 2，失败单元 2，未知单元 1）",
  );
});
