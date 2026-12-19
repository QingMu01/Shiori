import assert from "node:assert/strict";
import { test } from "node:test";

import {
  addImpact,
  applyEventPage,
  emptyImpact,
  eventImpact,
  impactOf,
  initialCursor,
  mergeImpact,
} from "./eventCursor.ts";
import type { Event, EventsReadResult } from "./types.ts";

function event(seq: number, event_type: string): Event {
  return { seq, event_type, at: "2026-12-19T00:00:00Z", data: {} };
}

function page(partial: Partial<EventsReadResult> & { events: Event[] }): EventsReadResult {
  const last = partial.events.length > 0 ? partial.events[partial.events.length - 1].seq : 0;
  return {
    next_seq: last,
    latest_seq: last,
    oldest_available_seq: 1,
    has_more: false,
    gap: false,
    ...partial,
  };
}

test("initialCursor clamps the starting point and starts at generation zero", () => {
  assert.deepEqual(initialCursor(), { afterSeq: 0, generation: 0, gapCount: 0, pages: 1 });
  assert.equal(initialCursor(42.9).afterSeq, 42);
  assert.equal(initialCursor(-5).afterSeq, 0);
});

test("an empty page leaves the cursor untouched", () => {
  const state = { afterSeq: 7, generation: 3, gapCount: 1, pages: 4 };
  const step = applyEventPage(
    state,
    page({ events: [], next_seq: 7, latest_seq: 7, oldest_available_seq: 0 }),
  );
  assert.equal(step.state.afterSeq, 7);
  assert.equal(step.state.generation, 3);
  assert.equal(step.state.gapCount, 1);
  assert.equal(step.state.pages, 5);
  assert.equal(step.gap, false);
  assert.equal(step.stalled, false);
  assert.deepEqual(step.impact, emptyImpact());
});

test("events are returned in seq order and the cursor moves to the last one", () => {
  const state = initialCursor(10);
  const step = applyEventPage(
    state,
    page({
      events: [event(12, "job.updated"), event(11, "session.changed"), event(13, "asset.created")],
      next_seq: 13,
      latest_seq: 13,
    }),
  );
  assert.deepEqual(
    step.events.map((item) => item.seq),
    [11, 12, 13],
  );
  assert.equal(step.state.afterSeq, 13);
  assert.equal(step.state.generation, 0);
  assert.equal(step.gap, false);
  assert.deepEqual(step.impact, { assets: true, collections: true, sessions: true, jobs: true });
});

test("the cursor never moves backwards even if next_seq is inconsistent", () => {
  const state = initialCursor(20);
  const step = applyEventPage(state, page({ events: [event(21, "asset.created")], next_seq: 5, latest_seq: 21 }));
  assert.equal(step.state.afterSeq, 21);
});

test("a reported gap bumps the generation and continues from the returned next_seq", () => {
  const state = { afterSeq: 100, generation: 4, gapCount: 2, pages: 9 };
  const step = applyEventPage(
    state,
    page({
      events: [event(500, "asset.metadata_updated"), event(501, "collection.updated")],
      next_seq: 501,
      latest_seq: 900,
      oldest_available_seq: 500,
      has_more: true,
      gap: true,
    }),
  );
  assert.equal(step.gap, true);
  assert.deepEqual(step.state, { afterSeq: 501, generation: 5, gapCount: 3, pages: 10 });
  assert.equal(step.stalled, false);
  assert.deepEqual(step.impact, { assets: true, collections: true, sessions: false, jobs: false });
});

test("a fully trimmed log with no events is still a gap", () => {
  const state = initialCursor(40);
  const step = applyEventPage(
    state,
    page({ events: [], next_seq: 40, latest_seq: 90, oldest_available_seq: 0, gap: true }),
  );
  assert.equal(step.gap, true);
  assert.equal(step.state.generation, 1);
  assert.equal(step.state.gapCount, 1);
  assert.equal(step.state.afterSeq, 40);
});

test("a stream that moved backwards is treated as a reset: gap and jump to the new tail", () => {
  const state = initialCursor(500);
  const step = applyEventPage(
    state,
    page({ events: [], next_seq: 500, latest_seq: 3, oldest_available_seq: 1 }),
  );
  assert.equal(step.gap, true);
  assert.equal(step.state.afterSeq, 3);
  assert.equal(step.state.generation, 1);
});

test("has_more without progress is reported as stalled so the poller cannot spin", () => {
  const state = initialCursor(5);
  const step = applyEventPage(state, page({ events: [], next_seq: 5, latest_seq: 50, has_more: true }));
  assert.equal(step.stalled, true);
  const progressing = applyEventPage(state, page({ events: [event(6, "job.updated")], has_more: true }));
  assert.equal(progressing.stalled, false);
});

test("applyEventPage does not mutate the previous state", () => {
  const state = { afterSeq: 1, generation: 0, gapCount: 0, pages: 1 };
  applyEventPage(state, page({ events: [event(2, "asset.created")], gap: true }));
  assert.deepEqual(state, { afterSeq: 1, generation: 0, gapCount: 0, pages: 1 });
});

test("event types map to the read models they can change", () => {
  assert.deepEqual(eventImpact("asset.metadata_updated"), {
    assets: true,
    collections: true,
    sessions: false,
    jobs: false,
  });
  assert.deepEqual(eventImpact("asset.metadata_reverted").assets, true);
  assert.deepEqual(eventImpact("asset.metadata_reviewed").assets, true);
  assert.deepEqual(eventImpact("collection.deleted").collections, true);
  assert.deepEqual(eventImpact("job.updated"), {
    assets: false,
    collections: false,
    sessions: false,
    jobs: true,
  });
  assert.deepEqual(eventImpact("session.changed"), {
    assets: false,
    collections: false,
    sessions: true,
    jobs: false,
  });
  assert.deepEqual(eventImpact("some.future_event"), emptyImpact());
});

test("impacts merge across events without losing a domain", () => {
  const impact = impactOf([event(1, "job.updated"), event(2, "session.changed")]);
  assert.deepEqual(impact, { assets: false, collections: false, sessions: true, jobs: true });
  const target = emptyImpact();
  addImpact(target, eventImpact("asset.created"));
  addImpact(target, eventImpact("job.updated"));
  assert.deepEqual(target, { assets: true, collections: true, sessions: false, jobs: true });
  const merged = mergeImpact(impact, target);
  assert.deepEqual(merged, { assets: true, collections: true, sessions: true, jobs: true });
  // merging must not change its inputs
  assert.equal(impact.assets, false);
  assert.equal(target.sessions, false);
});
