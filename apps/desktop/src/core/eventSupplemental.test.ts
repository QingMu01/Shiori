import assert from "node:assert/strict";
import { test } from "node:test";

import {
  addSupplementalImpact,
  emptySupplementalImpact,
  supplementalEventImpact,
} from "./eventCursor.ts";

test("approval and export events wake their own read models", () => {
  assert.deepEqual(supplementalEventImpact("approval.requested"), {
    sessions: false,
    jobs: false,
    approvals: true,
    deliveries: false,
  });
  assert.deepEqual(supplementalEventImpact("export.delivered"), {
    sessions: false,
    jobs: true,
    approvals: false,
    deliveries: true,
  });
  assert.deepEqual(supplementalEventImpact("export.failed"), {
    sessions: false,
    jobs: true,
    approvals: false,
    deliveries: true,
  });
  assert.deepEqual(supplementalEventImpact("asset.created"), emptySupplementalImpact());
});

test("library restore invalidates every operational read model", () => {
  const impact = supplementalEventImpact("library.restored");
  assert.equal(impact.sessions && impact.jobs && impact.approvals && impact.deliveries, true);
});

test("supplemental impacts merge without mutating the inputs", () => {
  const target = emptySupplementalImpact();
  addSupplementalImpact(target, supplementalEventImpact("approval.decided"));
  addSupplementalImpact(target, supplementalEventImpact("export.delivered"));
  assert.deepEqual(target, {
    sessions: false,
    jobs: true,
    approvals: true,
    deliveries: true,
  });
  const single = supplementalEventImpact("approval.decided");
  addSupplementalImpact(single, supplementalEventImpact("export.failed"));
  assert.equal(single.approvals, true);
  assert.equal(single.jobs, true);
  assert.equal(single.sessions, false);
  assert.equal(single.deliveries, true);
});
