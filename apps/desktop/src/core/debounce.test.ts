import assert from "node:assert/strict";
import { test } from "node:test";

import { createDebounced } from "./debounce.ts";

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("repeated schedule calls coalesce into one delayed task", async () => {
  let calls = 0;
  const debounced = createDebounced(() => {
    calls += 1;
  }, 25);
  debounced.schedule();
  debounced.schedule();
  debounced.schedule();
  assert.equal(debounced.pending(), true);
  assert.equal(calls, 0);
  await sleep(45);
  assert.equal(calls, 1);
  assert.equal(debounced.pending(), false);
});

test("cancel drops a pending task and later schedules still run", async () => {
  let calls = 0;
  const debounced = createDebounced(() => {
    calls += 1;
  }, 25);
  debounced.schedule();
  debounced.cancel();
  assert.equal(debounced.pending(), false);
  await sleep(40);
  assert.equal(calls, 0);
  debounced.schedule();
  await sleep(40);
  assert.equal(calls, 1);
});
