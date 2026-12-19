import assert from "node:assert/strict";
import { test } from "node:test";

import {
  addSupplementalImpact,
  emptySupplementalImpact,
  supplementalEventImpact,
} from "./eventCursor.ts";

test("output root scope events refresh sessions and the output root list", () => {
  for (const type of ["session.output_scope_changed", "output_root.added", "output_root.removed"]) {
    assert.deepEqual(supplementalEventImpact(type), {
      sessions: true,
      jobs: false,
      approvals: false,
      deliveries: false,
      outputRoots: true,
    });
  }
});

test("approval and export events wake their own read models", () => {
  assert.deepEqual(supplementalEventImpact("approval.requested"), {
    sessions: false,
    jobs: false,
    approvals: true,
    deliveries: false,
    outputRoots: false,
  });
  assert.deepEqual(supplementalEventImpact("export.delivered"), {
    sessions: false,
    jobs: true,
    approvals: false,
    deliveries: true,
    outputRoots: false,
  });
  assert.deepEqual(supplementalEventImpact("export.failed"), {
    sessions: false,
    jobs: true,
    approvals: false,
    deliveries: true,
    outputRoots: false,
  });
  assert.deepEqual(supplementalEventImpact("asset.created"), emptySupplementalImpact());
});

test("library restore invalidates every operational read model", () => {
  const impact = supplementalEventImpact("library.restored");
  assert.equal(impact.sessions && impact.jobs && impact.approvals && impact.deliveries && impact.outputRoots, true);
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
    outputRoots: false,
  });
  const single = supplementalEventImpact("approval.decided");
  addSupplementalImpact(single, supplementalEventImpact("output_root.added"));
  assert.equal(single.sessions, true);
  assert.equal(single.approvals, true);
  assert.equal(single.deliveries, false);
});
